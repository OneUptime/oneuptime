# Publieke API

Elke statuspagina beantwoordt een kleine reeks JSON-endpoints die alleen lezen: het overzicht, een samenvatting, de beschikbaarheid, incidenten, episodes, onderhoudsgebeurtenissen en aankondigingen. Het zijn de endpoints die de statuspagina zelf laadt, dus ze geven precies terug wat een bezoeker ziet, en een publieke pagina heeft geen API-sleutel nodig. Gebruik ze om je status te tonen in je eigen app, een chatbot of op een scherm aan de muur.

:::cards
- [Endpoints](#endpoints): Eén endpoint voor alles wat de pagina toont.
- [Het overzicht lezen](#het-overzicht-lezen): De hele pagina in één request, met curl, Node.js en Python.
- [De samenvatting lezen](#de-samenvatting-lezen): De status van elke resource, en wat in onderhoud is.
- [Beschikbaarheid over een periode](#beschikbaarheid-over-een-periode): Beschikbaarheid per resource en per groep, over maximaal 90 dagen.
- [Fouten](#fouten): Wat elke statuscode betekent.
:::

## Hoe een request wordt beantwoord

Elk request noemt de statuspagina bij haar ID of bij een van haar eigen domeinen. OneUptime zoekt de pagina op, past dezelfde toegangsregels toe als bij een bezoeker en antwoordt met JSON.

```mermaid title="Hoe een request aan de API van een statuspagina wordt beantwoord"
flowchart TB
    R["Request met het ID<br/>of domein van een<br/>statuspagina"] --> F{"Geldig gevormd ID<br/>of geverifieerd<br/>domein?"}
    F -->|"Ja"| A{"Pagina<br/>gearchiveerd?"}
    F -->|"Nee"| E404["404: Status Page<br/>not found"]
    A -->|"Nee"| IP{"Laat de<br/>IP-toegangslijst<br/>de aanroeper toe?"}
    A -->|"Ja"| E404
    IP -->|"Ja"| P{"Is de pagina<br/>publiek?"}
    IP -->|"Nee"| E403["403: IP-adres<br/>geblokkeerd"]
    P -->|"Nee"| S{"Aangemeld, wachtwoord<br/>of API-sleutel?"}
    P -->|"Ja"| OK["200 met JSON"]
    S -->|"Ja"| OK
    S -->|"Nee"| E401["401: niet<br/>geauthenticeerd"]
```

Een privépagina antwoordt een browser die zich erbij heeft aangemeld of haar met haar wachtwoord heeft ontgrendeld, of een server-side request met een project-API-sleutel in de `ApiKey`-header. Zie [Beperken wie de pagina mag zien](/docs/status-pages/index#beperken-wie-de-pagina-mag-zien).

Een geldig gevormd ID waar geen statuspagina bij hoort, volgt hetzelfde pad als een privépagina en krijgt `401`. Antwoordt een publieke pagina met `401`, controleer dan het ID.

### Een privéstatuspagina lezen met een API-sleutel

Integraties aan de serverkant en backend-proxy's kunnen een privéstatuspagina lezen door een project-API-sleutel in de `ApiKey`-header mee te sturen. De sleutel moet bij het project van de statuspagina horen en statuspagina's mogen lezen (bijvoorbeeld met **Statuspaginakijker**, **Kijker**, **Projectlid**, **Projectbeheerder**, **Projecteigenaar** of **Read Project Status Page**). Ook regels op de sleutel die per label iets toestaan of blokkeren, gelden daarbij. Zie [OneUptime API-referentie](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Houd je API-sleutel op de server en zet een project-API-sleutel nooit in code die in de browser draait. Antwoorden van een privéstatuspagina dragen altijd `Cache-Control: no-store`.

## Voordat je begint

- **Het ID van de statuspagina.** Open de pagina in het dashboard (**Statuspagina's → Alle statuspagina's**, dan de pagina). De kaart **Statuspaginadetails** op haar **Overzicht** toont de **Statuspagina-ID**.
- **De basis-URL.** Elk endpoint hieronder staat onder `/status-page-api`:

| Waar de pagina draait | Basis-URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| Zelf gehoste OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| Een eigen domein van de pagina | `https://status.example.com/status-page-api` |

Waar een pad hieronder `{statusPageIdOrDomain}` zegt, kun je het ID van de pagina sturen of een van haar geverifieerde eigen domeinen, zoals `status.example.com`. Het beschikbaarheidsendpoint neemt alleen het ID, en beantwoordt een domein met `401`.

## Endpoints

| Endpoint | Methoden | Geeft terug |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Alles wat het overzicht toont: de algemene status, resources en groepen, actieve incidenten en episodes, gepland onderhoud, lopende aankondigingen en de gegevens achter de beschikbaarheidsbalken. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | De pagina in het kort: haar algemene status, de status van elke resource en of lopend onderhoud die raakt, de actieve incidenten, en het lopende en komende onderhoud. |
| `/uptime/{statusPageId}` | `POST` | Beschikbaarheidspercentages per resource en per groep, over een periode. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | De incidenten die de pagina toont, met hun publieke notities en statuswijzigingen. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | Eén incident. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | De incidentepisodes die de pagina toont. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | Eén episode. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | De onderhoudsgebeurtenissen die de pagina toont, met hun publieke notities en statuswijzigingen. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | Eén onderhoudsgebeurtenis. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | De aankondigingen die de pagina toont. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | Eén aankondiging. |

De endpoints volgen de eigen instellingen van de pagina, in de kaart **Wat uw statuspagina toont** (zie [Kiezen wat er op de pagina komt](/docs/status-pages/index#kiezen-wat-er-op-de-pagina-komt)):

- Een lijst die is uitgeschakeld, weigert haar endpoint, bijvoorbeeld met `Incidents are not enabled on this status page.`
- Elke lijst reikt zo ver terug als haar instelling **De laatste … dagen weergeven** (standaard 14). De incidentenlijst bevat daarnaast elk incident dat nog niet is opgelost, de episodelijst elke episode die nog niet is opgelost, en de lijst met gepland onderhoud elke gebeurtenis die nog moet komen of loopt.
- Op ID wordt een incident, episode, gebeurtenis of aankondiging teruggegeven hoe oud die ook is, zodat een link naar een ouder exemplaar blijft werken. Een exemplaar dat de pagina helemaal niet toont, zoals een incident op een monitor die niet op de pagina staat, komt terug als lege lijst, net als een episode die privé is of op statuspagina's is verborgen. Een episode waarvan geen enkel incident op de pagina staat, krijgt `404`.

**Welke incidenten een pagina teruggeeft.** Het incidentenendpoint geeft de incidenten op de monitoren van de pagina terug, min de incidenten die tot andere statuspagina's zijn beperkt, en min elk incident dat niet tot deze pagina is beperkt als de pagina alleen incidenten toont die tot haar zijn beperkt (zie [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience)). Tot welke pagina's een incident is beperkt, staat nooit in het antwoord.

**Hoe een pagina haar incidenten indeelt.** Het overzicht en de lijsten met incidenten en episodes noemen de modus van de pagina in `incidentListMode`: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly`, of `None` in het overzicht van een pagina die incidenten noch episodes toont. Zolang de pagina zowel incidenten als episodes toont en **Gerelateerde incidenten bij episodes weergeven** aanstaat, bevat elke episode in `episodes` en `activeEpisodes` ook `incidents`: haar incidenten die de pagina toont, de nieuwste eerst, elk met zijn `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` en `monitors`. Een incident dat op ID wordt opgevraagd, bevat dan `partOfEpisodes`: elke episode waar het deel van uitmaakt, met haar `_id` en `title`. Wanneer de pagina per episode groepeert, met **Incidenten gegroepeerd per episode weergeven** aan, tekent ze een episode als één kaart en laat ze de incidenten van die episode weg uit de incidentkaarten, en blijft een episode zonder incidenten die de pagina toont buiten de lijsten; `incidents` en `activeIncidents` bevatten nog altijd elk incident dat de pagina toont, zodat een lezer die episodes negeert er geen mist. Overal waar een incident of een episode `monitors` noemt, zijn dat alleen de monitoren van de pagina zelf. Wanneer **Gerelateerde incidenten bij episodes weergeven** uit staat, wordt `incidents` weggelaten (er worden geen afzonderlijke incidenttitels bij de episode meegestuurd); zolang **Incidenten gegroepeerd per episode weergeven** aan staat, bevat elke episode in plaats daarvan `incidentIds`, zodat lezers die incidenten nog steeds in de episodekaart kunnen samenvoegen.

## Het overzicht lezen

Het overzicht is één request voor de hele pagina. Het zijn dezelfde gegevens die de statuspagina tekent, en ze zijn hooguit 15 seconden oud.

De dagen van de beschikbaarheidsbalken zijn UTC-dagen, tenzij u een tijdzone noemt: voeg `?timezone=Asia/Shanghai` toe aan een `GET`, of stuur `{"timezone": "Asia/Shanghai"}` als body van een `POST`, en `uptimeDailyAggregate` en `monitorGroupUptimeDailyAggregate` worden in de dagen van die zone verdeeld, zoals de statuspagina het voor elke bezoeker vraagt. Een zone die de server niet kent, is UTC, en beide zeggen in hun `timezone` in welke zone ze zijn verdeeld. Op een pagina met [servicetijden](/docs/status-pages/resources-and-groups#uptimepercentages-en-geschiedenisgrafieken) zijn het altijd de dagen in de tijdzone van de servicetijden.

`monitorStatusTimelines` bevat de statuswijzigingen van de monitoren van de pagina over de periode van de beschikbaarheidsbalken, de nieuwste eerst, hooguit 10.000: op een pagina waarvan de monitoren flapperen het grootste deel van het antwoord. De statuspagina tekent er niets uit en vraagt het overzicht zonder ze op, en dat kunt u ook: voeg `?monitorStatusTimelines=false` toe aan een `GET`, of stuur `{"monitorStatusTimelines": false}` als body van een `POST`. De balken en beschikbaarheidspercentages worden gelezen uit `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` en `monitorGroupMergedDowntime`, die de server uit elke statuswijziging meet.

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

De algemene status is de slechtste huidige status van de monitoren en monitorgroepen op de pagina, die met de hoogste prioriteit. Resources die de pagina als **Niet bewaakt** toont, vermeld in `notMonitoredResourceIds`, tellen niet mee. Een monitorstatus ziet er zo uit:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### Wat het overzicht teruggeeft

| Sleutel | Wat erin staat |
| --- | ------------- |
| `overallStatus` | De algemene status van de pagina, een monitorstatus zoals hierboven. Een pagina waar niets op staat, krijgt de status van het project met de laagste prioriteit, en een pagina die al haar resources als **Niet bewaakt** toont, krijgt `null`. |
| `statusPage` | De publieke instellingen van de pagina: titel, beschrijving, branding en wat ze toont. Op een pagina met [servicetijden](/docs/status-pages/resources-and-groups#uptimepercentages-en-geschiedenisgrafieken) ook `serviceHours` en `serviceHoursTimezone`, en `serviceHoursExceptHolidays` wanneer feestdagen worden weggelaten. |
| `statusPageResources` | Elke resource: weergavenaam, beschrijving, groep, monitor of monitorgroep, en weergaveopties. |
| `resourceGroups` | De groepen, met `parentStatusPageGroupId` voor geneste groepen. |
| `monitorStatuses` | Elke monitorstatus van het project, van de laagste prioriteit naar de hoogste. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | De huidige status van elke monitorgroep op de pagina, en de monitoren erin. |
| `notMonitoredResourceIds` | De ID's van de resources die de pagina als **Niet bewaakt** toont: een monitor waarvan de bewaking uit staat, of een monitorgroep waarvan alle monitoren die uit hebben staan. De lijst bevat ook de resources in `notMonitoredYetResourceIds`. Ze bepalen geen status, en zo'n groep heeft geen vermelding in `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | De ID's van de resources die de pagina als **Nog niet bewaakt** toont: een monitor die nog door niets is gecontroleerd en nog in de operationele status staat waarin elke monitor begint, of een monitorgroep waarvan nog geen enkele monitor is gecontroleerd. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | Waaruit de beschikbaarheidsbalken worden getekend, en de kleurregels voor de balken van de pagina. Op een pagina met servicetijden zegt elke dag in `serviceSeconds` hoeveel van zijn seconden ze beslaan: `0` op een gesloten dag. |
| `monitorStatusTimelines` | De statuswijzigingen van de monitoren van de pagina over de periode van de beschikbaarheidsbalken, de nieuwste eerst, hooguit 10.000. Weggelaten als u het overzicht zonder ze opvraagt. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | De onopgeloste incidenten die de pagina toont, hun publieke notities en statuswijzigingen, en de incidentstatussen van het project. |
| `timelineIncidents` | De incidenten in het venster van de beschikbaarheidsbalken, opgeloste incidenten inbegrepen, voor de tooltips van de balken. |
| `timelineEpisodes` | Op een pagina die episodes toont maar geen incidenten — of een pagina die incidenten per episode groepeert terwijl **Gerelateerde incidenten bij episodes weergeven** uit staat — wat de tooltips en dagdialogen van de uptimebalken in plaats van die gegroepeerde incidenten tonen: elke episode achter een incident in het venster van de balken, met alleen `declaredAt` en de `monitors` van de pagina voor elk van de incidenten die de pagina zelfstandig zou tonen. Leeg op elke andere pagina. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | Hetzelfde voor incidentepisodes. Elke episode bevat `monitors`, de monitoren van de pagina waar de getoonde incidenten op zitten, en zolang de pagina ook incidenten toont, `incidents` (of `incidentIds` wanneer gegroepeerd met **Gerelateerde incidenten bij episodes weergeven** uit). |
| `incidentListMode` | Hoe de pagina haar incidenten en episodes indeelt: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` of `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | De onderhoudsgebeurtenissen die nog moeten komen of lopen, hun publieke notities en statuswijzigingen. |
| `timelineScheduledMaintenanceEvents` | De onderhoudsgebeurtenissen in het venster van de beschikbaarheidsbalken die zijn begonnen, of ze nu lopen of voorbij zijn, voor de tooltips van de balken en het dialoogvenster van elke dag: de gebeurtenissen die de pagina toont en die een van haar monitoren bevatten, elk met alleen de monitoren van de pagina. |
| `activeAnnouncements` | De aankondigingen die nu worden getoond: begonnen en nog niet afgelopen. |

## De samenvatting lezen

De samenvatting is het overzicht, ingekort tot wat een monitoringtool van een pagina wil weten: de status van elke resource, en of een lopende onderhoudsgebeurtenis die raakt. Ze blijft klein, hoeveel geschiedenis de pagina ook toont, en ze is wat de [monitor voor externe statuspagina's](/docs/monitor/external-status-page-monitor#oneuptime-statuspaginas) van een andere OneUptime leest. Ze komt uit dezelfde cache als het overzicht, na dezelfde toegangsregels.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Het antwoord:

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

| Sleutel | In de samenvatting |
| --- | -------------- |
| `overallStatus` | De algemene status van de pagina, zoals haar banner die toont: `name`, `color` en `isOperational`. `null` als de pagina al haar resources als **Niet bewaakt** toont. |
| `resources` | Elke resource die de pagina toont, in haar volgorde: de `name` op de pagina, de `groupName` met de groepen erboven, de `currentStatus`, `isMonitored`, en `isUnderMaintenance`. |
| `activeIncidents` | De onopgeloste incidenten die de pagina toont, elk met de `affectedResourceIds` van de resources die het raakt. Op een pagina die episodes toont maar geen incidenten, zijn het haar actieve episodes, die haar overzicht als actieve incidenten vermeldt. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | De onderhoudsgebeurtenissen die lopen of nog komen, elk met haar `affectedResourceIds`. |

De `currentStatus` van een resource is `null` als de pagina die niet toont, en als `isMonitored` `false` is: niets controleert de resource, omdat de bewaking van haar monitor uit staat of elke monitor van haar monitorgroep die uit heeft staan, dus toont de pagina haar als **Niet bewaakt**, of niets heeft haar nog gecontroleerd, dus toont de pagina haar als **Nog niet bewaakt**. `isUnderMaintenance` is `true` zolang een lopende gebeurtenis een van de monitoren van de resource noemt, of een monitor in de monitorgroep ervan, in welke status die monitoren ook staan.

## Beschikbaarheid over een periode

`POST /uptime/{statusPageId}` geeft de beschikbaarheid van elke resource en groep op de pagina tussen twee datums terug. Beide datums zijn optioneel:

| Veld | Standaard | Opmerkingen |
| ----- | ------- | ----- |
| `startDate` | 14 dagen geleden | Een datum en tijd volgens ISO 8601. |
| `endDate` | Nu | Mag niet vóór `startDate` liggen. De periode mag hooguit 90 dagen beslaan. |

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

Het antwoord:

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

| Sleutel | Wat erin staat |
| --- | ------------- |
| `statusPageResourceUptimes` | De resources die in geen enkele groep zitten, die bezoekers bovenaan de pagina zien. |
| `groupUptimes` | Eén item per groep. `uptimePercent` en `currentStatus` van een groep dekken elke resource eronder, geneste groepen inbegrepen; haar `statusPageResourceUptimes` noemt alleen de resources die er direct in zitten. Bouw de boom opnieuw op met `parentStatusPageGroupId`. |
| `uptimePercent` | Afgerond op de eigen precisie van de resource of groep. `null` als de resource of groep geen beschikbaarheidspercentage toont. |
| `currentStatus` | `null` als de resource of groep haar huidige status niet toont. |
| `isMonitored` | `false` als de pagina de resource als **Niet bewaakt** toont, en voor een groep als dat geldt voor elke resource eronder. Haar `currentStatus` is dan `null`. |

Tijd telt als downtime wanneer de monitorstatus een van de statussen onder **Telt als downtime** van de pagina is. Op een pagina met servicetijden telt alleen de tijd daarbinnen, en het antwoord noemt ze met dezelfde sleutels als `statusPage` in het overzicht.

## Incidenten, episodes, onderhoud en aankondigingen

Elk van deze endpoints, de lijsten en de afzonderlijke items, beantwoordt `GET` en ook `POST`.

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

| Endpoint | Sleutels in het antwoord |
| -------- | -------------------- |
| Incidenten | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Episodes | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Onderhoudsgebeurtenissen | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Aankondigingen | `announcements`, `statusPageResources`, `monitorsInGroup` |

Een request voor één item antwoordt met dezelfde sleutels, met dat ene record erin.

## Fouten

Een fout antwoordt met een statuscode en JSON-inhoud die de reden noemt:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Status | Wanneer |
| ------ | ---- |
| `400` | Het request vraagt om iets wat de pagina niet toont, zoals een uitgeschakelde lijst, de beschikbaarheidsperiode is langer dan 90 dagen of eindigt voordat ze begint, of de `ApiKey`-header is ongeldig, verlopen of uitgeschakeld. |
| `401` | De pagina is privé, en het request heeft geen aangemelde sessie, wachtwoord of `ApiKey`-header ervoor. Ook een geldig gevormd ID waar geen statuspagina bij hoort, krijgt `401`. |
| `402` | De `ApiKey`-header hoort bij een project waarvan het abonnement geen API-sleutels omvat. |
| `403` | De IP-toegangslijst van de pagina bevat het adres van de aanroeper niet. |
| `404` | Het ID is niet geldig gevormd, geen geverifieerd eigen domein komt overeen, de pagina is gearchiveerd of de `ApiKey`-header behoort tot een ander project. Ook een episode waarvan geen enkel incident op de pagina staat, krijgt `404`. |
| `422` | De `ApiKey`-header hoort bij het project van de pagina, maar heeft geen toestemming om deze statuspagina te lezen (of is uitgesloten door tot labels beperkte machtigingen of een blokkeerregel). |

## Andere manieren om een statuspagina te lezen

- **RSS.** Elke statuspagina biedt `/rss`, een feed van haar incidenten en episodes, aankondigingen en onderhoudsgebeurtenissen, elk gedateerd zoals de pagina ze dateert, met de incidenten ingedeeld zoals de pagina ze indeelt. Zie [De insluitbare badge en de RSS-feed](/docs/status-pages/index#de-insluitbare-badge-en-de-rss-feed).
- **llms.txt.** Naast `/rss` biedt elke statuspagina `/llms.txt`, dat AI-agents naar de RSS-feed en de overzichts-JSON verwijst.
- **MCP.** AI-agents kunnen de pagina lezen via de MCP-server van OneUptime op `https://oneuptime.com/mcp`, zonder API-sleutel, door het ID of domein van de pagina mee te geven als `statusPageIdOrDomain`. Dit staat standaard aan; zet het uit met **MCP-server inschakelen** onder **Geavanceerd → Delen & rapporten** (op het tabblad **MCP**) in het zijmenu van de pagina. Zie [MCP-server](/docs/ai/mcp-server).
- **De REST API.** Om statuspagina's, resources, abonnees en aankondigingen te maken of te wijzigen, gebruik je de [OneUptime API](/docs/api-reference/api-reference) met een API-sleutel.

## Volgende stappen

:::cards
- [Statuspagina's – Overzicht](/docs/status-pages/index): Wat een statuspagina toont en wie haar mag zien.
- [Statuspagina – bronnen en groepen](/docs/status-pages/resources-and-groups): De resources en groepen die deze endpoints teruggeven.
- [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience): Waarom de ene pagina een incident toont dat de andere niet toont.
- [Statuspagina – branding en domeinen](/docs/status-pages/branding-and-domains): De pagina, en deze endpoints, op je eigen domein aanbieden.
:::
