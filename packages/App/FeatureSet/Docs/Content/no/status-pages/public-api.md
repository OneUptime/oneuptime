# Offentlig API

Hver statusside svarer på et lite sett med JSON-endepunkter som bare leser: oversikten, et sammendrag, oppetiden, hendelsene, episodene, vedlikeholdshendelser og kunngjøringene. Det er endepunktene statussiden selv laster, så de returnerer nøyaktig det en besøkende ser, og en offentlig side trenger ingen API-nøkkel. Bruk dem til å vise statusen din i din egen app, en chatbot eller på en veggskjerm.

:::cards
- [Endepunkter](#endepunkter): Ett endepunkt for hver ting siden viser.
- [Les oversikten](#les-oversikten): Hele siden i én request, med curl, Node.js og Python.
- [Les sammendraget](#les-sammendraget): Statusen til hver ressurs, og hva som er under vedlikehold.
- [Oppetid for et datointervall](#oppetid-for-et-datointervall): Oppetid per ressurs og gruppe, for opptil 90 dager.
- [Feil](#feil): Hva hver statuskode betyr.
:::

## Slik besvares en request

Hver request oppgir statussiden med ID-en eller et av de egendefinerte domenene. OneUptime finner siden, bruker de samme tilgangsreglene som en besøkende møter, og svarer med JSON.

```mermaid title="Slik besvares en request til API-et for en statusside"
flowchart TB
    R["Request med ID-en<br/>eller domenet til<br/>en statusside"] --> F{"Velformet ID<br/>eller verifisert<br/>domene?"}
    F -->|"Ja"| A{"Er siden<br/>arkivert?"}
    F -->|"Nei"| E404["404: Status Page<br/>not found"]
    A -->|"Nei"| IP{"Slipper<br/>IP-tillatelseslisten<br/>inn den som kaller?"}
    A -->|"Ja"| E404
    IP -->|"Ja"| P{"Er siden<br/>offentlig?"}
    IP -->|"Nei"| E403["403: IP-adresse<br/>blokkert"]
    P -->|"Nei"| S{"Logget inn, passord<br/>eller API-nøkkel?"}
    P -->|"Ja"| OK["200 med JSON"]
    S -->|"Ja"| OK
    S -->|"Nei"| E401["401: ikke<br/>autentisert"]
```

En privat side svarer en nettleser som har logget inn på den eller låst den opp med passordet, eller en server-side forespørsel med en prosjekt-API-nøkkel i `ApiKey`-headeren. Se [Å begrense hvem som kan se siden](/docs/status-pages/index#å-begrense-hvem-som-kan-se-siden).

En velformet ID som ingen statusside har, går samme vei som en privat side og får svaret `401`. Svarer en offentlig side med `401`, så sjekk ID-en.

### Les en privat statusside med en API-nøkkel

Integrasjoner på serversiden og backend-proxyer kan lese en privat statusside ved å sende en prosjekt-API-nøkkel i `ApiKey`-headeren. Nøkkelen må tilhøre prosjektet til statussiden og ha tillatelse til å lese statussider (for eksempel med **Statussideleser**, **Leser**, **Prosjektmedlem**, **Prosjektadministrator**, **Prosjekteier** eller **Read Project Status Page**). Regler på nøkkelen som tillater eller blokkerer etter etikett, gjelder også. Se [OneUptime API-referanse](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Behold API-nøkkelen din på serveren, og legg aldri en prosjekt-API-nøkkel i kode som kjører i nettleseren. Svar fra en privat statusside har alltid `Cache-Control: no-store`.

## Før du begynner

- **ID-en til statussiden.** Åpne siden i dashbordet (**Statussider → Alle statussider**, deretter siden). Kortet **Detaljer for statusside** på **Oversikt** viser **Statusside-ID**.
- **Basis-URL-en.** Alle endepunktene nedenfor ligger under `/status-page-api`:

| Hvor siden kjører | Basis-URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| Selvhostet OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| Et egendefinert domene for siden | `https://status.example.com/status-page-api` |

Der en sti nedenfor sier `{statusPageIdOrDomain}`, kan du sende ID-en til siden eller et av de verifiserte egendefinerte domenene, for eksempel `status.example.com`. Oppetidsendepunktet tar bare ID-en, og svarer på et domene med `401`.

## Endepunkter

| Endepunkt | Metoder | Returnerer |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Alt oversikten viser: den samlede statusen, ressurser og grupper, aktive hendelser og episoder, planlagt vedlikehold, aktuelle kunngjøringer og dataene bak oppetidsstolpene. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | Siden i korte trekk: den samlede statusen, statusen til hver ressurs og om pågående vedlikehold berører den, de aktive hendelsene, og det pågående og kommende vedlikeholdet. |
| `/uptime/{statusPageId}` | `POST` | Oppetidsprosenter per ressurs og per gruppe, for et datointervall. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | Hendelsene siden viser, med offentlige notater og tilstandsendringer. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | Én hendelse. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | Hendelsesepisodene siden viser. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | Én episode. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | Vedlikeholdshendelsene siden viser, med offentlige notater og tilstandsendringer. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | Én vedlikeholdshendelse. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | Kunngjøringene siden viser. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | Én kunngjøring. |

Endepunktene følger sidens egne innstillinger, i kortet **Hva statussiden din viser** (se [Å velge hva som vises på siden](/docs/status-pages/index#å-velge-hva-som-vises-på-siden)):

- En liste som er slått av, avviser endepunktet sitt, for eksempel med `Incidents are not enabled on this status page.`
- Hver liste går så langt tilbake som innstillingen **Vis de siste … dagene** (14 som standard). Hendelseslisten tar i tillegg med alle hendelser som ikke er løst ennå, episodelisten alle episoder som ikke er løst ennå, og listen over planlagt vedlikehold alle hendelser som kommer eller pågår.
- Etter ID returneres en hendelse, episode, vedlikeholdshendelse eller kunngjøring uansett hvor gammel den er, så en lenke til en eldre fortsetter å virke. En som siden ikke viser i det hele tatt, for eksempel en hendelse på en monitor som ikke er på siden, kommer tilbake som en tom liste, og det gjør også en episode som er privat eller skjult på statussider. En episode der ingen av hendelsene er på siden, får svaret `404`.

**Hvilke hendelser en side returnerer.** Hendelsesendepunktet returnerer hendelsene på sidens monitorer, minus dem som er begrenset til andre statussider, og minus alle hendelser som ikke er begrenset til denne siden hvis siden bare viser hendelser som er begrenset til den (se [Én statusside per målgruppe](/docs/status-pages/one-status-page-per-audience)). Hvilke sider en hendelse er begrenset til, er aldri en del av svaret.

**Hvordan en side organiserer hendelsene sine.** Oversikten og listene over hendelser og episoder oppgir sidens visningsmodus i `incidentListMode`: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly`, eller `None` i oversikten for en side som verken viser hendelser eller episoder. Så lenge siden viser både hendelser og episoder, og **Vis relaterte hendelser på episoder** er på, har hver episode i `episodes` og `activeEpisodes` også `incidents`: hendelsene i den som siden viser, nyeste først, hver med `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` og `monitors`. En hendelse som hentes etter ID, har da `partOfEpisodes`: hver episode den er en del av, med `_id` og `title`. Når siden grupperer etter episode, med **Vis hendelser gruppert etter episode** på, tegner siden en episode som ett kort og utelater hendelsene i den fra hendelseskortene, og en episode uten noen av hendelsene siden viser, utelates fra listene; `incidents` og `activeIncidents` inneholder fortsatt alle hendelser siden viser, så en leser som ignorerer episoder, ikke går glipp av noen. Overalt der en hendelse eller en episode oppgir `monitors`, er det bare sidens egne. Når **Vis relaterte hendelser på episoder** er av, utelates `incidents` (ingen enkelthendelsestitler sendes på episoden); mens **Vis hendelser gruppert etter episode** er på, har hver episode i stedet `incidentIds` slik at lesere fortsatt kan folde disse hendelsene inn i episodekortet.

## Les oversikten

Oversikten er én request for hele siden. Det er de samme dataene statussiden tegner, og de er høyst 15 sekunder gamle.

Dagene i oppetidsstolpene er UTC-dager med mindre du oppgir en tidssone: legg til `?timezone=Asia/Shanghai` i en `GET`, eller send `{"timezone": "Asia/Shanghai"}` som body i en `POST`, så deles `uptimeDailyAggregate` og `monitorGroupUptimeDailyAggregate` opp i dagene i den sonen, slik statussiden ber om for hver besøkende. En sone serveren ikke kjenner, er UTC, og begge sier i sin `timezone` hvilken sone de ble delt opp i. På en side med [servicetid](/docs/status-pages/resources-and-groups#oppetidsprosenter-og-historikkdiagrammer) er det alltid dagene i tidssonen til servicetiden.

`monitorStatusTimelines` inneholder statusendringene for sidens monitorer i oppetidsstolpenes periode, de nyeste først, høyst 10 000: på en side der monitorene flakser, mesteparten av svaret. Statussiden tegner ingenting ut fra dem og ber om oversikten uten dem, og det kan du også: legg til `?monitorStatusTimelines=false` i en `GET`, eller send `{"monitorStatusTimelines": false}` som body i en `POST`. Stolpene og oppetidsprosentene leses fra `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` og `monitorGroupMergedDowntime`, som serveren måler ut fra hver statusendring.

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

Den samlede statusen er den verste nåværende statusen blant monitorene og monitorgruppene på siden, den med høyest prioritet. Ressurser siden viser som **Ikke overvåket**, oppført i `notMonitoredResourceIds`, holdes utenfor. En monitorstatus ser slik ut:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### Hva oversikten returnerer

| Nøkkel | Hva den inneholder |
| --- | ------------- |
| `overallStatus` | Sidens samlede status, en monitorstatus som over. En side uten noe på får prosjektets status med lavest prioritet, og en side der alle ressursene er **Ikke overvåket**, får `null`. |
| `statusPage` | Sidens offentlige innstillinger: tittel, beskrivelse, merkevare og hva den viser. På en side med [servicetid](/docs/status-pages/resources-and-groups#oppetidsprosenter-og-historikkdiagrammer) også `serviceHours` og `serviceHoursTimezone`, og `serviceHoursExceptHolidays` når helligdager er utelatt. |
| `statusPageResources` | Hver ressurs: visningsnavn, beskrivelse, gruppe, monitor eller monitorgruppe og visningsvalg. |
| `resourceGroups` | Gruppene, med `parentStatusPageGroupId` for nestede grupper. |
| `monitorStatuses` | Alle monitorstatusene i prosjektet, fra lavest prioritet til høyest. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | Nåværende status for hver monitorgruppe på siden, og monitorene i den. |
| `notMonitoredResourceIds` | ID-ene til ressursene siden viser som **Ikke overvåket**: en monitor med overvåking slått av, eller en monitorgruppe der alle monitorene har den slått av. Listen tar også med ressursene i `notMonitoredYetResourceIds`. De avgjør ingen status, og en slik gruppe har ingen oppføring i `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | ID-ene til ressursene siden viser som **Ikke overvåket ennå**: en monitor som ingenting har sjekket ennå, fortsatt med statusen i drift som hver monitor starter med, eller en monitorgruppe der ingen av monitorene er sjekket ennå. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | Det oppetidsstolpene tegnes ut fra, og sidens fargeregler for stolpene. På en side med servicetid sier hver dag i `serviceSeconds` hvor mange av sekundene dens servicetiden dekker: `0` på en stengt dag. |
| `monitorStatusTimelines` | Statusendringene for sidens monitorer i oppetidsstolpenes periode, de nyeste først, høyst 10 000. Utelates når du ber om oversikten uten dem. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | De uløste hendelsene siden viser, deres offentlige notater og tilstandsendringer, og prosjektets hendelsestilstander. |
| `timelineIncidents` | Hendelsene i tidsvinduet til oppetidsstolpene, løste hendelser medregnet, for verktøytipsene til stolpene. |
| `timelineEpisodes` | På en side som viser episoder men ikke hendelser — eller en side som grupperer hendelser etter episode med **Vis relaterte hendelser på episoder** av — det som oppetidsstolpenes verktøytips og dagdialoger viser i stedet for de grupperte hendelsene: hver episode bak en hendelse i stolpenes vindu, med bare `declaredAt` og sidens `monitors` for hver av hendelsene siden ville vist alene. Tom på alle andre sider. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | Det samme for hendelsesepisoder. Hver episode har `monitors`, sidens monitorer som de viste hendelsene gjelder, og mens siden også viser hendelser, `incidents` (eller `incidentIds` når gruppert med **Vis relaterte hendelser på episoder** av). |
| `incidentListMode` | Hvordan siden organiserer hendelsene og episodene sine: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` eller `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | Vedlikeholdshendelsene som kommer eller pågår, deres offentlige notater og tilstandsendringer. |
| `timelineScheduledMaintenanceEvents` | Vedlikeholdshendelsene i tidsvinduet til oppetidsstolpene som har startet, enten de pågår eller er over, for verktøytipsene til stolpene og dialogen for hver dag: de siden viser og som gjelder en av monitorene på siden, hver med bare sidens monitorer. |
| `activeAnnouncements` | Kunngjøringene som vises nå: startet og ikke avsluttet. |

## Les sammendraget

Sammendraget er oversikten skåret ned til det et overvåkingsverktøy spør en side om: statusen til hver ressurs, og om en pågående vedlikeholdshendelse berører den. Det forblir lite uansett hvor mye historikk siden viser, og det er det [monitoren for eksterne statussider](/docs/monitor/external-status-page-monitor#oneuptime-statussider) til en annen OneUptime leser. Det kommer fra den samme hurtigbufferen som oversikten, etter de samme tilgangsreglene.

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

| Nøkkel | I sammendraget |
| --- | -------------- |
| `overallStatus` | Den samlede statusen til siden, slik banneret viser den: `name`, `color` og `isOperational`. `null` når hver ressurs på siden er **Ikke overvåket**. |
| `resources` | Hver ressurs siden viser, i rekkefølgen sin: `name` på siden, `groupName` med gruppene over, `currentStatus`, `isMonitored` og `isUnderMaintenance`. |
| `activeIncidents` | De uløste hendelsene siden viser, hver med `affectedResourceIds` for ressursene den berører. På en side som viser episoder, men ikke hendelser, er det de aktive episodene, som oversikten viser som sidens aktive hendelser. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | Vedlikeholdshendelsene som pågår eller kommer, hver med sine `affectedResourceIds`. |

`currentStatus` til en ressurs er `null` når siden ikke viser den, og når `isMonitored` er `false`: ingenting sjekker ressursen, fordi overvåkingen av monitoren er slått av, eller fordi alle monitorene i monitorgruppen har den slått av, så siden viser den som **Ikke overvåket**, eller ingenting har sjekket den ennå, så siden viser den som **Ikke overvåket ennå**. `isUnderMaintenance` er `true` mens en pågående hendelse nevner en av monitorene til ressursen, eller en monitor i monitorgruppen dens, uansett hvilken status de monitorene har.

## Oppetid for et datointervall

`POST /uptime/{statusPageId}` returnerer oppetiden for hver ressurs og gruppe på siden mellom to datoer. Begge datoene er valgfrie:

| Felt | Standard | Merknader |
| ----- | ------- | ----- |
| `startDate` | For 14 dager siden | En dato og et klokkeslett etter ISO 8601. |
| `endDate` | Nå | Kan ikke være før `startDate`. Intervallet kan dekke høyst 90 dager. |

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

| Nøkkel | Hva den inneholder |
| --- | ------------- |
| `statusPageResourceUptimes` | Ressursene som ikke ligger i noen gruppe, de besøkende ser øverst på siden. |
| `groupUptimes` | Én oppføring per gruppe. `uptimePercent` og `currentStatus` for en gruppe dekker alle ressurser under den, nestede grupper medregnet; dens `statusPageResourceUptimes` viser bare ressursene som ligger rett i den. Bygg opp treet igjen med `parentStatusPageGroupId`. |
| `uptimePercent` | Avrundet til ressursens eller gruppens egen presisjon. `null` når ressursen eller gruppen ikke viser en oppetidsprosent. |
| `currentStatus` | `null` når ressursen eller gruppen ikke viser sin nåværende status. |
| `isMonitored` | `false` når siden viser ressursen som **Ikke overvåket**, og for en gruppe når hver ressurs under den er det. `currentStatus` er da `null`. |

Tid teller som nedetid når monitorstatusen er en av sidens statuser under **Teller som nedetid**. På en side med servicetid teller bare tiden i den, og svaret oppgir den med de samme nøklene som `statusPage` i oversikten.

## Hendelser, episoder, vedlikehold og kunngjøringer

Hvert av disse endepunktene, både listene og enkeltoppføringene, svarer på `GET` i tillegg til `POST`.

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

| Endepunkt | Nøkler i svaret |
| -------- | -------------------- |
| Hendelser | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Episoder | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Vedlikeholdshendelser | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Kunngjøringer | `announcements`, `statusPageResources`, `monitorsInGroup` |

En request etter én oppføring svarer med de samme nøklene, som inneholder den ene posten.

## Feil

En feil svarer med en statuskode og JSON-innhold som forteller hvorfor:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Status | Når |
| ------ | ---- |
| `400` | Requesten ber om noe siden ikke viser, for eksempel en liste som er slått av, oppetidsintervallet er lengre enn 90 dager eller slutter før det begynner, eller `ApiKey`-headeren er ugyldig, utløpt eller deaktivert. |
| `401` | Siden er privat, og requesten har verken en innlogget økt, et passord eller en `ApiKey`-header til den. En velformet ID som ingen statusside har, får også svaret `401`. |
| `402` | `ApiKey`-headeren tilhører et prosjekt med en plan som ikke omfatter API-nøkler. |
| `403` | IP-tillatelseslisten til siden inneholder ikke adressen til den som kaller. |
| `404` | ID-en er ikke velformet, ingen verifisert egendefinert domene passer, siden er arkivert, eller `ApiKey`-headeren tilhører et annet prosjekt. En episode der ingen av hendelsene er på siden, får også svaret `404`. |
| `422` | `ApiKey`-headeren tilhører sidens prosjekt, men har ikke tillatelse til å lese denne statussiden (eller er utelukket av tillatelser som er begrenset til etiketter, eller av en blokkeringsregel). |

## Andre måter å lese en statusside på

- **RSS.** Hver statusside leverer `/rss`, en strøm av hendelsene og episodene, kunngjøringene og vedlikeholdshendelsene, hver datert slik siden daterer den, med hendelsene organisert slik siden organiserer dem. Se [Det innebygde merket og RSS-strømmen](/docs/status-pages/index#det-innebygde-merket-og-rss-strømmen).
- **llms.txt.** Ved siden av `/rss` leverer hver statusside `/llms.txt`, som viser KI-agenter vei til RSS-strømmen og JSON-en for oversikten.
- **MCP.** KI-agenter kan lese siden gjennom MCP-serveren til OneUptime på `https://oneuptime.com/mcp`, uten API-nøkkel, ved å oppgi ID-en eller domenet til siden som `statusPageIdOrDomain`. Den er slått på som standard; slå den av med **Aktiver MCP-server** under **Avansert → Deling og rapporter** (på fanen **MCP**) i sidemenyen til siden. Se [MCP-server](/docs/ai/mcp-server).
- **REST-API-et.** For å opprette eller endre statussider, ressurser, abonnenter og kunngjøringer bruker du [OneUptime API-et](/docs/api-reference/api-reference) med en API-nøkkel.

## Neste steg

:::cards
- [Statussider – Oversikt](/docs/status-pages/index): Hva en statusside viser, og hvem som kan se den.
- [Statusside – ressurser og grupper](/docs/status-pages/resources-and-groups): Ressursene og gruppene disse endepunktene returnerer.
- [Én statusside per målgruppe](/docs/status-pages/one-status-page-per-audience): Hvorfor én side viser en hendelse som en annen ikke viser.
- [Statusside – merkevare og domener](/docs/status-pages/branding-and-domains): Lever siden, og disse endepunktene, på ditt eget domene.
:::
