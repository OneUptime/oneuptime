# Öffentliche API

Jede Statusseite beantwortet eine kleine Reihe von JSON-Endpunkten, die nur lesen: ihre Übersicht, eine Zusammenfassung, Verfügbarkeit, Vorfälle, Episoden, Wartungsereignisse und Ankündigungen. Es sind die Endpunkte, die die Statusseite selbst lädt; sie liefern also genau das, was ein Besucher sieht, und eine öffentliche Seite braucht keinen API-Schlüssel. Nutzen Sie sie, um Ihren Status in Ihrer eigenen App, einem Chatbot oder auf einem Wandbildschirm zu zeigen.

:::cards
- [Endpunkte](#endpunkte): Ein Endpunkt für alles, was die Seite zeigt.
- [Die Übersicht lesen](#die-übersicht-lesen): Die ganze Seite in einer Anfrage, mit curl, Node.js und Python.
- [Die Zusammenfassung lesen](#die-zusammenfassung-lesen): Der Status jeder Ressource und was gerade gewartet wird.
- [Verfügbarkeit für einen Zeitraum](#verfügbarkeit-für-einen-zeitraum): Verfügbarkeit pro Ressource und Gruppe, für bis zu 90 Tage.
- [Fehler](#fehler): Was jeder Statuscode bedeutet.
:::

## Wie eine Anfrage beantwortet wird

Jede Anfrage nennt die Statusseite über ihre ID oder über eine ihrer eigenen Domains. OneUptime findet die Seite, wendet dieselben Zugriffsregeln an, denen ein Besucher begegnet, und antwortet mit JSON.

```mermaid title="Wie eine Anfrage an die Statusseiten-API beantwortet wird"
flowchart TB
    R["Anfrage mit der ID<br/>oder Domain einer<br/>Statusseite"] --> F{"Gültig geformte ID<br/>oder verifizierte<br/>Domain?"}
    F -->|"Ja"| A{"Seite<br/>archiviert?"}
    F -->|"Nein"| E404["404: Status Page<br/>not found"]
    A -->|"Nein"| IP{"Lässt die<br/>IP-Freigabeliste<br/>den Aufrufer zu?"}
    A -->|"Ja"| E404
    IP -->|"Ja"| P{"Ist die Seite<br/>öffentlich?"}
    IP -->|"Nein"| E403["403: IP-Adresse<br/>gesperrt"]
    P -->|"Nein"| S{"Angemeldet, Passwort<br/>oder API-Schlüssel?"}
    P -->|"Ja"| OK["200 mit JSON"]
    S -->|"Ja"| OK
    S -->|"Nein"| E401["401: nicht<br/>authentifiziert"]
```

Eine private Seite antwortet einem Browser, der sich bei ihr angemeldet oder sie mit ihrem Passwort entsperrt hat, oder einer serverseitigen Anfrage mit einem Projekt-API-Schlüssel im `ApiKey`-Header. Siehe [Einschränken, wer die Seite sehen darf](/docs/status-pages/index#einschränken-wer-die-seite-sehen-darf).

Eine gültig geformte ID, zu der es keine Statusseite gibt, nimmt denselben Weg wie eine private Seite und wird mit `401` beantwortet. Antwortet eine öffentliche Seite mit `401`, prüfen Sie die ID.

### Eine private Statusseite mit einem API-Schlüssel lesen

Serverseitige Integrationen und Backend-Proxys können eine private Statusseite lesen, indem sie einen Projekt-API-Schlüssel im `ApiKey`-Header senden. Der Schlüssel muss zum Projekt der Statusseite gehören und Statusseiten lesen dürfen (etwa mit **Statusseiten-Betrachter**, **Betrachter**, **Projektmitglied**, **Projektadministrator**, **Projektinhaber** oder **Read Project Status Page**). Auch auf Labels beschränkte Erlaubnis- oder Sperrregeln des Schlüssels gelten dabei. Siehe [OneUptime-API-Referenz](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Behalten Sie Ihren API-Schlüssel auf dem Server, und betten Sie einen Projekt-API-Schlüssel nie in Code ein, der im Browser läuft. Antworten einer privaten Statusseite tragen immer `Cache-Control: no-store`.

## Bevor Sie beginnen

- **Die ID der Statusseite.** Öffnen Sie die Seite im Dashboard (**Statusseiten → Alle Statusseiten**, dann die Seite). Die Karte **Statusseiten-Details** auf ihrer **Übersicht** zeigt die **Statusseiten-ID**.
- **Die Basis-URL.** Jeder Endpunkt unten liegt unter `/status-page-api`:

| Wo die Seite läuft | Basis-URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| Selbst gehostetes OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| Eine eigene Domain der Seite | `https://status.example.com/status-page-api` |

Wo ein Pfad unten `{statusPageIdOrDomain}` sagt, können Sie die ID der Seite oder eine ihrer verifizierten eigenen Domains senden, etwa `status.example.com`. Der Verfügbarkeits-Endpunkt nimmt nur die ID und beantwortet eine Domain mit `401`.

## Endpunkte

| Endpunkt | Methoden | Liefert |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Alles, was die Übersicht zeigt: den Gesamtstatus, Ressourcen und Gruppen, aktive Vorfälle und Episoden, geplante Wartung, laufende Ankündigungen und die Daten hinter den Verfügbarkeitsbalken. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | Die Seite in Kürze: ihr Gesamtstatus, der Status jeder Ressource und ob eine laufende Wartung sie betrifft, die aktiven Vorfälle und die laufende und anstehende Wartung. |
| `/uptime/{statusPageId}` | `POST` | Verfügbarkeit in Prozent pro Ressource und pro Gruppe, für einen Zeitraum. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | Die Vorfälle, die die Seite auflistet, mit ihren öffentlichen Notizen und Statuswechseln. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | Ein Vorfall. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | Die Vorfall-Episoden, die die Seite auflistet. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | Eine Episode. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | Die Wartungsereignisse, die die Seite auflistet, mit ihren öffentlichen Notizen und Statuswechseln. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | Ein Wartungsereignis. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | Die Ankündigungen, die die Seite auflistet. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | Eine Ankündigung. |

Die Endpunkte folgen den eigenen Einstellungen der Seite in der Karte **Was Ihre Statusseite zeigt** (siehe [Auswählen, was auf der Seite erscheint](/docs/status-pages/index#auswählen-was-auf-der-seite-erscheint)):

- Eine ausgeschaltete Liste verweigert ihren Endpunkt, zum Beispiel mit `Incidents are not enabled on this status page.`
- Jede Liste reicht so weit zurück, wie ihre Einstellung **Die letzten … Tage anzeigen** sagt (standardmäßig 14). Die Vorfallliste enthält außerdem jeden noch nicht behobenen Vorfall, die Episodenliste jede noch nicht behobene Episode und die Liste der geplanten Wartung jedes Ereignis, das noch bevorsteht oder gerade läuft.
- Über seine ID wird ein Vorfall, eine Episode, ein Ereignis oder eine Ankündigung unabhängig vom Alter geliefert, sodass ein Link auf einen älteren Eintrag weiter funktioniert. Einer, den die Seite überhaupt nicht zeigt, etwa ein Vorfall an einem Monitor, der nicht auf der Seite ist, kommt als leere Liste zurück, ebenso eine Episode, die privat oder auf Statusseiten ausgeblendet ist. Eine Episode, von der kein Vorfall auf der Seite ist, wird mit `404` beantwortet.

**Welche Vorfälle eine Seite liefert.** Der Vorfall-Endpunkt liefert die Vorfälle an den Monitoren der Seite, ohne die auf andere Statusseiten beschränkten, und ohne jeden nicht auf diese Seite beschränkten Vorfall, wenn die Seite nur auf sie beschränkte Vorfälle zeigt (siehe [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience)). Auf welche Seiten ein Vorfall beschränkt ist, steht nie in der Antwort.

**Wie eine Seite ihre Vorfälle anordnet.** Die Übersicht und die Vorfall- und Episodenlisten nennen den Modus der Seite in `incidentListMode`: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` oder `None` in der Übersicht einer Seite, die weder Vorfälle noch Episoden zeigt. Solange die Seite sowohl Vorfälle als auch Episoden zeigt und **Zugehörige Vorfälle bei Episoden anzeigen** an ist, hat jede Episode in `episodes` und `activeEpisodes` den Schlüssel `incidents`: diejenigen ihrer Vorfälle, die die Seite zeigt, die neuesten zuerst, jeder mit `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` und `monitors`. Ein über seine ID gelesener Vorfall hat dann `partOfEpisodes`: jede Episode, zu der er gehört, mit ihrer `_id` und ihrem `title`. Gruppiert die Seite nach Episode, weil **Vorfälle nach Episode gruppiert anzeigen** an ist, zeichnet sie eine Episode als eine Karte und lässt ihre Vorfälle bei den Vorfallkarten weg, und eine Episode, von deren Vorfällen die Seite keinen zeigt, fehlt in den Listen; `incidents` und `activeIncidents` enthalten trotzdem jeden Vorfall, den die Seite zeigt, und wer Episoden ignoriert, verpasst so keinen. Wo immer ein Vorfall oder eine Episode `monitors` nennt, sind es nur die Monitore der Seite. Ist **Zugehörige Vorfälle bei Episoden anzeigen** aus, entfällt `incidents` (es werden keine einzelnen Vorfalltitel an der Episode gesendet); solange **Vorfälle nach Episode gruppiert anzeigen** an ist, trägt jede Episode stattdessen `incidentIds`, damit Leser diese Vorfälle weiterhin in die Episodenkarte einklappen können.

## Die Übersicht lesen

Die Übersicht ist eine Anfrage für die ganze Seite. Es sind dieselben Daten, die die Statusseite zeichnet, und sie sind höchstens 15 Sekunden alt.

Die Tage der Verfügbarkeitsbalken sind UTC-Tage, solange Sie keine Zeitzone angeben: Hängen Sie `?timezone=Asia/Shanghai` an ein `GET` an oder senden Sie `{"timezone": "Asia/Shanghai"}` als Body eines `POST`, dann werden `uptimeDailyAggregate` und `monitorGroupUptimeDailyAggregate` in die Tage dieser Zone geschnitten, so wie die Statusseite es für jeden Besucher anfragt. Eine Zone, die der Server nicht kennt, ist UTC, und beide sagen in ihrem `timezone`, in welcher Zone sie geschnitten wurden. Auf einer Seite mit [Servicezeiten](/docs/status-pages/resources-and-groups#verfügbarkeitsprozente-und-verlaufsdiagramme) sind es immer die Tage in der Zeitzone der Servicezeiten.

`monitorStatusTimelines` enthält die Statuswechsel der Monitore der Seite im Zeitraum der Verfügbarkeitsbalken, die neuesten zuerst, höchstens 10.000: auf einer Seite, deren Monitore flattern, den größten Teil der Antwort. Die Statusseite zeichnet nichts daraus und fragt die Übersicht ohne sie an, und das können Sie auch: Hängen Sie `?monitorStatusTimelines=false` an ein `GET` an oder senden Sie `{"monitorStatusTimelines": false}` als Body eines `POST`. Die Balken und Verfügbarkeitsprozente werden aus `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` und `monitorGroupMergedDowntime` gelesen, die der Server aus jedem Statuswechsel misst.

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

Der Gesamtstatus ist der schlechteste aktuelle Status der Monitore und Monitorgruppen auf der Seite, der mit der höchsten Priorität. Ressourcen, die die Seite als **Nicht überwacht** zeigt, aufgeführt in `notMonitoredResourceIds`, bleiben außen vor. Ein Monitorstatus sieht so aus:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### Was die Übersicht liefert

| Schlüssel | Was er enthält |
| --- | ------------- |
| `overallStatus` | Den Gesamtstatus der Seite, einen Monitorstatus wie oben. Eine Seite, auf der nichts steht, erhält den Status des Projekts mit der niedrigsten Priorität, und eine Seite, deren Ressourcen alle **Nicht überwacht** sind, erhält `null`. |
| `statusPage` | Die öffentlichen Einstellungen der Seite: Titel, Beschreibung, Branding und was sie zeigt. Auf einer Seite mit [Servicezeiten](/docs/status-pages/resources-and-groups#verfügbarkeitsprozente-und-verlaufsdiagramme) auch `serviceHours` und `serviceHoursTimezone` sowie `serviceHoursExceptHolidays`, wenn Feiertage ausgenommen sind. |
| `statusPageResources` | Jede Ressource: ihren Anzeigenamen, ihre Beschreibung, Gruppe, ihren Monitor oder ihre Monitorgruppe und ihre Anzeigeoptionen. |
| `resourceGroups` | Die Gruppen, mit `parentStatusPageGroupId` für verschachtelte Gruppen. |
| `monitorStatuses` | Jeden Monitorstatus des Projekts, von der niedrigsten Priorität bis zur höchsten. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | Den aktuellen Status jeder Monitorgruppe auf der Seite und die Monitore darin. |
| `notMonitoredResourceIds` | Die IDs der Ressourcen, die die Seite als **Nicht überwacht** zeigt: ein Monitor mit ausgeschalteter Überwachung oder eine Monitorgruppe, deren Monitore sie alle ausgeschaltet haben. Die Liste enthält auch die Ressourcen in `notMonitoredYetResourceIds`. Sie entscheiden keinen Status, und eine solche Gruppe hat keinen Eintrag in `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | Die IDs der Ressourcen, die die Seite als **Noch nicht überwacht** zeigt: ein Monitor, den noch nichts geprüft hat und der noch im betriebsbereiten Status ist, in dem jeder Monitor beginnt, oder eine Monitorgruppe, von deren Monitoren noch keiner geprüft wurde. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | Woraus die Verfügbarkeitsbalken gezeichnet werden, und die Balkenfarbregeln der Seite. Auf einer Seite mit Servicezeiten sagt jeder Tag in `serviceSeconds`, wie viele seiner Sekunden sie abdecken: `0` an einem geschlossenen Tag. |
| `monitorStatusTimelines` | Die Statuswechsel der Monitore der Seite im Zeitraum der Verfügbarkeitsbalken, die neuesten zuerst, höchstens 10.000. Fehlen, wenn Sie die Übersicht ohne sie anfragen. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | Die nicht behobenen Vorfälle, die die Seite zeigt, ihre öffentlichen Notizen und Statuswechsel sowie die Vorfallstatus des Projekts. |
| `timelineIncidents` | Die Vorfälle im Zeitfenster der Verfügbarkeitsbalken, behobene eingeschlossen, für die Tooltips der Balken. |
| `timelineEpisodes` | Auf einer Seite, die Episoden, aber keine Vorfälle zeigt — oder auf einer Seite, die Vorfälle nach Episode gruppiert, während **Zugehörige Vorfälle bei Episoden anzeigen** aus ist — das, was die Tooltips und Tagesdialoge der Verfügbarkeitsbalken statt der gruppierten Vorfälle auflisten: jede Episode hinter einem Vorfall im Zeitfenster der Balken und von jedem ihrer Vorfälle, den die Seite einzeln zeigen würde, nur `declaredAt` und die `monitors` der Seite. Auf jeder anderen Seite leer. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | Dasselbe für Vorfall-Episoden. Jede Episode hat `monitors`, die Monitore der Seite, die von ihren gezeigten Vorfällen betroffen sind, und, solange die Seite auch Vorfälle zeigt, `incidents` (oder `incidentIds`, wenn gruppiert und **Zugehörige Vorfälle bei Episoden anzeigen** aus ist). |
| `incidentListMode` | Wie die Seite ihre Vorfälle und Episoden anordnet: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` oder `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | Die Wartungsereignisse, die noch bevorstehen oder gerade laufen, ihre öffentlichen Notizen und Statuswechsel. |
| `timelineScheduledMaintenanceEvents` | Die Wartungsereignisse im Zeitfenster der Verfügbarkeitsbalken, die schon begonnen haben, ob sie noch laufen oder vorbei sind, für die Tooltips und Tagesdialoge der Balken: nur solche, die die Seite zeigt und die einen ihrer Monitore betreffen, jedes nur mit den Monitoren der Seite. |
| `activeAnnouncements` | Die Ankündigungen, die gerade angezeigt werden: begonnen und nicht beendet. |

## Die Zusammenfassung lesen

Die Zusammenfassung ist die Übersicht, gekürzt auf das, was ein Überwachungswerkzeug von einer Seite wissen will: den Status jeder Ressource und ob ein laufendes Wartungsereignis sie betrifft. Sie bleibt klein, wie viel Verlauf die Seite auch zeigt, und sie ist das, was der [Monitor für externe Statusseiten](/docs/monitor/external-status-page-monitor#oneuptime-statusseiten) eines anderen OneUptime liest. Sie stammt aus demselben Cache wie die Übersicht, nach denselben Zugriffsregeln.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Die Antwort:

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

| Schlüssel | In der Zusammenfassung |
| --- | -------------- |
| `overallStatus` | Der Gesamtstatus der Seite, wie ihr Banner ihn zeigt: `name`, `color` und `isOperational`. `null`, wenn jede Ressource der Seite **Nicht überwacht** ist. |
| `resources` | Jede Ressource, die die Seite zeigt, in ihrer Reihenfolge: ihr `name` auf der Seite, ihr `groupName` mit den Gruppen darüber, ihr `currentStatus`, `isMonitored` und `isUnderMaintenance`. |
| `activeIncidents` | Die ungelösten Vorfälle, die die Seite zeigt, jeweils mit den `affectedResourceIds` der Ressourcen, die sie betreffen. Auf einer Seite, die Episoden, aber keine Vorfälle zeigt, ihre aktiven Episoden, die ihre Übersicht als ihre aktiven Vorfälle aufführt. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | Die Wartungsereignisse, die laufen oder noch anstehen, jeweils mit ihren `affectedResourceIds`. |

Der `currentStatus` einer Ressource ist `null`, wenn die Seite ihn nicht zeigt, und wenn `isMonitored` `false` ist: Nichts prüft die Ressource, weil die Überwachung ihres Monitors ausgeschaltet ist oder jeder Monitor ihrer Monitorgruppe sie ausgeschaltet hat, also zeigt die Seite sie als **Nicht überwacht**, oder noch nichts hat sie geprüft, also zeigt die Seite sie als **Noch nicht überwacht**. `isUnderMaintenance` ist `true`, solange ein laufendes Ereignis einen der Monitore der Ressource oder einen Monitor ihrer Monitorgruppe nennt, gleich in welchem Status diese Monitore sind.

## Verfügbarkeit für einen Zeitraum

`POST /uptime/{statusPageId}` liefert die Verfügbarkeit jeder Ressource und Gruppe der Seite zwischen zwei Daten. Beide Daten sind optional:

| Feld | Standard | Hinweise |
| ----- | ------- | ----- |
| `startDate` | Vor 14 Tagen | Datum und Uhrzeit nach ISO 8601. |
| `endDate` | Jetzt | Darf nicht vor `startDate` liegen. Der Zeitraum darf höchstens 90 Tage umfassen. |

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

Die Antwort:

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

| Schlüssel | Was er enthält |
| --- | ------------- |
| `statusPageResourceUptimes` | Die Ressourcen ohne Gruppe, die Besucher oben auf der Seite sehen. |
| `groupUptimes` | Ein Eintrag pro Gruppe. `uptimePercent` und `currentStatus` einer Gruppe decken jede Ressource unter ihr ab, verschachtelte Gruppen eingeschlossen; ihr `statusPageResourceUptimes` listet nur die Ressourcen direkt in ihr. Bauen Sie den Baum mit `parentStatusPageGroupId` wieder auf. |
| `uptimePercent` | Gerundet auf die eigene Genauigkeit der Ressource oder Gruppe. `null`, wenn die Ressource oder Gruppe keinen Verfügbarkeitsprozentsatz zeigt. |
| `currentStatus` | `null`, wenn die Ressource oder Gruppe ihren aktuellen Status nicht zeigt. |
| `isMonitored` | `false`, wenn die Seite die Ressource als **Nicht überwacht** zeigt, und bei einer Gruppe, wenn das für jede Ressource darunter gilt. Ihr `currentStatus` ist dann `null`. |

Zeit zählt als Ausfallzeit, wenn ihr Monitorstatus einer der Status unter **Zählt als Ausfallzeit** der Seite ist. Auf einer Seite mit Servicezeiten zählt nur die Zeit darin, und die Antwort nennt sie mit denselben Schlüsseln wie `statusPage` in der Übersicht.

## Vorfälle, Episoden, Wartung und Ankündigungen

Jeder dieser Endpunkte, die Listen wie die einzelnen Einträge, beantwortet `GET` ebenso wie `POST`.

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

| Endpunkt | Schlüssel in der Antwort |
| -------- | -------------------- |
| Vorfälle | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Episoden | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Wartungsereignisse | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Ankündigungen | `announcements`, `statusPageResources`, `monitorsInGroup` |

Eine Anfrage nach einem einzelnen Eintrag antwortet mit denselben Schlüsseln, die diesen einen Datensatz enthalten.

## Fehler

Ein Fehler antwortet mit einem Statuscode und einem JSON-Inhalt, der den Grund nennt:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Status | Wann |
| ------ | ---- |
| `400` | Die Anfrage fragt nach etwas, das die Seite nicht zeigt, etwa einer ausgeschalteten Liste, der Verfügbarkeitszeitraum ist länger als 90 Tage oder endet, bevor er beginnt, oder der `ApiKey`-Header ist ungültig, abgelaufen oder deaktiviert. |
| `401` | Die Seite ist privat, und die Anfrage hat weder eine angemeldete Sitzung noch das Passwort oder einen `ApiKey`-Header dafür. Auch eine gültig geformte ID, zu der es keine Statusseite gibt, wird mit `401` beantwortet. |
| `402` | Der `ApiKey`-Header gehört zu einem Projekt, dessen Tarif keine API-Schlüssel enthält. |
| `403` | Die IP-Freigabeliste der Seite enthält die Adresse des Aufrufers nicht. |
| `404` | Die ID ist nicht gültig geformt, keine verifizierte eigene Domain passt, die Seite ist archiviert, oder der `ApiKey`-Header gehört zu einem anderen Projekt. Auch eine Episode, von der kein Vorfall auf der Seite ist, wird mit `404` beantwortet. |
| `422` | Der `ApiKey`-Header gehört zum Projekt der Seite, hat aber keine Berechtigung, diese Statusseite zu lesen (oder ist durch auf Labels beschränkte Berechtigungen oder eine Sperrregel ausgeschlossen). |

## Andere Wege, eine Statusseite zu lesen

- **RSS.** Jede Statusseite stellt `/rss` bereit, einen Feed ihrer Vorfälle und Episoden, Ankündigungen und Wartungsereignisse, jeweils so datiert, wie die Seite sie datiert, und die Vorfälle so angeordnet, wie die Seite sie anordnet. Siehe [Das einbettbare Badge und der RSS-Feed](/docs/status-pages/index#das-einbettbare-badge-und-der-rss-feed).
- **llms.txt.** Neben `/rss` stellt jede Statusseite `/llms.txt` bereit, das KI-Agenten auf den RSS-Feed und das Übersichts-JSON verweist.
- **MCP.** KI-Agenten können die Seite über den MCP-Server von OneUptime unter `https://oneuptime.com/mcp` lesen, ohne API-Schlüssel, indem sie die ID oder Domain der Seite als `statusPageIdOrDomain` übergeben. Er ist standardmäßig eingeschaltet; schalten Sie ihn mit **MCP-Server aktivieren** unter **Erweitert → Freigabe & Berichte** (auf dem Tab **MCP**) im Seitenmenü der Seite aus. Siehe [MCP-Server](/docs/ai/mcp-server).
- **Die REST-API.** Um Statusseiten, Ressourcen, Abonnenten und Ankündigungen zu erstellen oder zu ändern, verwenden Sie die [OneUptime-API](/docs/api-reference/api-reference) mit einem API-Schlüssel.

## Nächste Schritte

:::cards
- [Statusseiten – Übersicht](/docs/status-pages/index): Was eine Statusseite zeigt und wer sie sehen darf.
- [Statusseiten – Ressourcen & Gruppen](/docs/status-pages/resources-and-groups): Die Ressourcen und Gruppen, die diese Endpunkte liefern.
- [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience): Warum eine Seite einen Vorfall auflistet, den eine andere nicht zeigt.
- [Statusseiten – Branding & Domains](/docs/status-pages/branding-and-domains): Die Seite und diese Endpunkte unter Ihrer eigenen Domain ausliefern.
:::
