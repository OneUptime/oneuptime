# API pubblica

Ogni pagina di stato risponde a un piccolo insieme di endpoint JSON in sola lettura: la sua panoramica, un riepilogo, la disponibilità, gli incidenti, gli episodi, gli eventi di manutenzione e gli annunci. Sono gli endpoint che la pagina di stato stessa carica, quindi restituiscono esattamente ciò che vede un visitatore, e una pagina pubblica non richiede alcuna chiave API. Usali per mostrare il tuo stato nella tua app, in un chatbot o su uno schermo a parete.

:::cards
- [Endpoint](#endpoint): Un endpoint per ogni cosa che mostra la pagina.
- [Leggere la panoramica](#leggere-la-panoramica): L'intera pagina in una richiesta, con curl, Node.js e Python.
- [Leggere il riepilogo](#leggere-il-riepilogo): Lo stato di ogni risorsa, e cosa è in manutenzione.
- [Disponibilità in un intervallo di date](#disponibilità-in-un-intervallo-di-date): La disponibilità per risorsa e per gruppo, fino a 90 giorni.
- [Errori](#errori): Cosa significa ogni codice di stato.
:::

## Come viene gestita una richiesta

Ogni richiesta indica la pagina di stato con il suo ID o con uno dei suoi domini personalizzati. OneUptime trova la pagina, applica le stesse regole di accesso che incontra un visitatore e risponde in JSON.

```mermaid title="Come viene gestita una richiesta all'API di una pagina di stato"
flowchart TB
    R["Richiesta con l'ID<br/>o il dominio di una<br/>pagina di stato"] --> F{"ID ben formato<br/>o dominio<br/>verificato?"}
    F -->|"Sì"| A{"Pagina<br/>archiviata?"}
    F -->|"No"| E404["404: Status Page<br/>not found"]
    A -->|"No"| IP{"La lista di IP<br/>consentiti fa passare<br/>il chiamante?"}
    A -->|"Sì"| E404
    IP -->|"Sì"| P{"La pagina<br/>è pubblica?"}
    IP -->|"No"| E403["403: indirizzo IP<br/>bloccato"]
    P -->|"No"| S{"Accesso, password<br/>o chiave API?"}
    P -->|"Sì"| OK["200 con JSON"]
    S -->|"Sì"| OK
    S -->|"No"| E401["401: non<br/>autenticato"]
```

Una pagina privata risponde a un browser che vi ha effettuato l'accesso o che l'ha sbloccata con la sua password, oppure a una richiesta lato server con una chiave API di progetto nell'intestazione `ApiKey`. Vedi [Limitare chi può vedere la pagina](/docs/status-pages/index#limitare-chi-può-vedere-la-pagina).

Un ID ben formato che non appartiene a nessuna pagina di stato segue lo stesso percorso di una pagina privata e riceve `401`. Se una pagina pubblica risponde `401`, controlla l'ID.

### Leggere una pagina di stato privata con una chiave API

Le integrazioni lato server e i proxy di backend possono leggere una pagina di stato privata inviando una chiave API di progetto nell'intestazione `ApiKey`. La chiave deve appartenere al progetto della pagina di stato e avere il permesso di leggere le pagine di stato (come **Visualizzatore delle pagine di stato**, **Visualizzatore**, **Membro del progetto**, **Amministratore del progetto**, **Proprietario del progetto** o **Read Project Status Page**), e valgono anche le eventuali regole della chiave che consentono o bloccano in base alle etichette. Vedi [Riferimento API OneUptime](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Tieni la tua chiave API sul server e non inserire mai una chiave API di progetto in codice che gira nel browser. Le risposte di una pagina di stato privata hanno sempre `Cache-Control: no-store`.

## Prima di iniziare

- **L'ID della pagina di stato.** Apri la pagina nella dashboard (**Pagine di stato → Tutte le pagine di stato**, poi la pagina). La scheda **Dettagli della pagina di stato** nella sua **Panoramica** mostra l'**ID della pagina di stato**.
- **L'URL di base.** Ogni endpoint qui sotto si trova sotto `/status-page-api`:

| Dove gira la pagina | URL di base |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| OneUptime self-hosted | `https://<your-oneuptime-host>/status-page-api` |
| Un dominio personalizzato della pagina | `https://status.example.com/status-page-api` |

Dove un percorso qui sotto riporta `{statusPageIdOrDomain}`, puoi inviare l'ID della pagina o uno dei suoi domini personalizzati verificati, come `status.example.com`. L'endpoint della disponibilità accetta solo l'ID, e a un dominio risponde `401`.

## Endpoint

| Endpoint | Metodi | Restituisce |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Tutto ciò che mostra la panoramica: lo stato complessivo, le risorse e i gruppi, gli incidenti e gli episodi attivi, la manutenzione programmata, gli annunci in corso e i dati delle barre di disponibilità. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | La pagina in breve: lo stato generale, lo stato di ogni risorsa e se una manutenzione in corso la riguarda, gli incidenti attivi, e la manutenzione in corso e in arrivo. |
| `/uptime/{statusPageId}` | `POST` | Le percentuali di disponibilità per risorsa e per gruppo, in un intervallo di date. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | Gli incidenti che la pagina elenca, con le loro note pubbliche e i cambi di stato. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | Un incidente. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | Gli episodi di incidenti che la pagina elenca. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | Un episodio. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | Gli eventi di manutenzione che la pagina elenca, con le loro note pubbliche e i cambi di stato. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | Un evento di manutenzione. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | Gli annunci che la pagina elenca. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | Un annuncio. |

Gli endpoint seguono le impostazioni della pagina stessa, nella scheda **Cosa mostra la tua pagina di stato** (vedi [Scegliere che cosa compare sulla pagina](/docs/status-pages/index#scegliere-che-cosa-compare-sulla-pagina)):

- Un elenco disattivato rifiuta il suo endpoint, ad esempio con `Incidents are not enabled on this status page.`
- Ogni elenco risale fino a dove indica la sua impostazione **Mostra … giorni di cronologia** (14 per impostazione predefinita). L'elenco degli incidenti include anche ogni incidente non ancora risolto, quello degli episodi ogni episodio non ancora risolto, e quello della manutenzione programmata ogni evento in arrivo o in corso.
- Con il suo ID, un incidente, un episodio, un evento o un annuncio viene restituito qualunque sia la sua età, quindi un link a uno più vecchio continua a funzionare. Uno che la pagina non mostra affatto, come un incidente su un monitor che non è nella pagina, torna come elenco vuoto, e così un episodio privato o nascosto dalle pagine di stato. Un episodio di cui nessun incidente è nella pagina riceve `404`.

**Quali incidenti restituisce una pagina.** L'endpoint degli incidenti restituisce gli incidenti sui monitor della pagina, meno quelli limitati ad altre pagine di stato, e meno ogni incidente non limitato a questa pagina se la pagina mostra solo gli incidenti limitati a lei (vedi [Una pagina di stato per pubblico](/docs/status-pages/one-status-page-per-audience)). Le pagine a cui un incidente è limitato non fanno mai parte della risposta.

**Come una pagina organizza i suoi incidenti.** La panoramica e gli elenchi degli incidenti e degli episodi indicano la modalità della pagina in `incidentListMode`: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly`, o `None` nella panoramica di una pagina che non mostra né incidenti né episodi. Finché la pagina mostra sia gli incidenti sia gli episodi e **Mostra incidenti correlati negli episodi** è attivo, ogni episodio in `episodes` e `activeEpisodes` include `incidents`: quelli dei suoi incidenti che la pagina mostra, dal più recente al più vecchio, ciascuno con il suo `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` e `monitors`. Un incidente letto tramite il suo ID include allora `partOfEpisodes`: ogni episodio di cui fa parte, con il suo `_id` e il suo `title`. In modalità raggruppata per episodio, con **Mostra incidenti raggruppati per episodio** attivo, la pagina disegna un episodio come un'unica scheda e lascia i suoi incidenti fuori dalle schede degli incidenti, e un episodio di cui la pagina non mostra alcun incidente resta fuori dagli elenchi; `incidents` e `activeIncidents` contengono comunque ogni incidente che la pagina mostra, quindi chi ignora gli episodi non ne perde nessuno. Ovunque un incidente o un episodio nomini i suoi `monitors`, sono solo quelli della pagina. Quando **Mostra incidenti correlati negli episodi** è disattivato, `incidents` viene omesso (non vengono inviati i titoli dei singoli incidenti sull'episodio); mentre **Mostra incidenti raggruppati per episodio** è attivo, ogni episodio porta invece `incidentIds` così i lettori possono comunque raggruppare quegli incidenti nella scheda dell'episodio.

## Leggere la panoramica

La panoramica è una sola richiesta per l'intera pagina. Sono gli stessi dati che disegna la pagina di stato, e hanno al massimo 15 secondi.

I giorni delle barre di disponibilità sono giorni UTC, a meno che non indichiate un fuso orario: aggiungete `?timezone=Asia/Shanghai` a una `GET`, oppure inviate `{"timezone": "Asia/Shanghai"}` come corpo di una `POST`, e `uptimeDailyAggregate` e `monitorGroupUptimeDailyAggregate` vengono divisi nei giorni di quel fuso, come la pagina di stato chiede per ogni visitatore. Un fuso che il server non conosce vale UTC, ed entrambi dicono nel loro `timezone` in quale fuso sono stati divisi. Su una pagina con [orario di servizio](/docs/status-pages/resources-and-groups#percentuali-di-tempo-di-attività-e-grafici-della-cronologia) sono sempre i giorni del fuso orario di quell'orario.

`monitorStatusTimelines` contiene i cambi di stato dei monitor della pagina nel periodo delle barre di disponibilità, i più recenti per primi, al massimo 10.000: su una pagina i cui monitor oscillano, la maggior parte della risposta. La pagina di stato non ne disegna nulla e chiede la panoramica senza di essi, e potete farlo anche voi: aggiungete `?monitorStatusTimelines=false` a una `GET`, oppure inviate `{"monitorStatusTimelines": false}` come corpo di una `POST`. Le barre e le percentuali di disponibilità vengono lette da `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` e `monitorGroupMergedDowntime`, che il server misura a partire da ogni cambio di stato.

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

Lo stato complessivo è il peggior stato attuale dei monitor e dei gruppi di monitor sulla pagina, quello con la priorità più alta. Le risorse che la pagina mostra come **Non monitorato**, elencate in `notMonitoredResourceIds`, ne restano fuori. Uno stato di monitor ha questo aspetto:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### Cosa restituisce la panoramica

| Chiave | Cosa contiene |
| --- | ------------- |
| `overallStatus` | Lo stato complessivo della pagina, uno stato di monitor come quello sopra. Una pagina che non contiene nulla riceve lo stato del progetto con la priorità più bassa, e una pagina che mostra tutte le sue risorse come **Non monitorato** riceve `null`. |
| `statusPage` | Le impostazioni pubbliche della pagina: titolo, descrizione, branding e ciò che mostra. Su una pagina con [orario di servizio](/docs/status-pages/resources-and-groups#percentuali-di-tempo-di-attività-e-grafici-della-cronologia), anche `serviceHours` e `serviceHoursTimezone`, e `serviceHoursExceptHolidays` quando le festività sono escluse. |
| `statusPageResources` | Ogni risorsa: il nome visualizzato, la descrizione, il gruppo, il monitor o gruppo di monitor e le opzioni di visualizzazione. |
| `resourceGroups` | I gruppi, con `parentStatusPageGroupId` per i gruppi annidati. |
| `monitorStatuses` | Ogni stato di monitor del progetto, dalla priorità più bassa alla più alta. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | Lo stato attuale di ogni gruppo di monitor della pagina, e i monitor che contiene. |
| `notMonitoredResourceIds` | Gli ID delle risorse che la pagina mostra come **Non monitorato**: un monitor con il monitoraggio disattivato, o un gruppo di monitor i cui monitor lo hanno tutti disattivato. Include anche le risorse di `notMonitoredYetResourceIds`. Non decidono alcuno stato, e un gruppo così non ha voce in `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | Gli ID delle risorse che la pagina mostra come **Non ancora monitorato**: un monitor che niente ha ancora controllato, ancora nello stato operativo in cui parte ogni monitor, o un gruppo di monitor in cui nessun monitor è stato ancora controllato. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | Ciò da cui vengono disegnate le barre di disponibilità, e le regole di colore delle barre della pagina. Su una pagina con orario di servizio, ogni giorno dice in `serviceSeconds` quanti dei suoi secondi copre: `0` in un giorno di chiusura. |
| `monitorStatusTimelines` | I cambi di stato dei monitor della pagina nel periodo delle barre di disponibilità, i più recenti per primi, al massimo 10.000. Assenti quando chiedete la panoramica senza di essi. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | Gli incidenti non risolti che la pagina mostra, le loro note pubbliche e i cambi di stato, e gli stati degli incidenti del progetto. |
| `timelineIncidents` | Gli incidenti nella finestra delle barre di disponibilità, compresi quelli risolti, per i tooltip delle barre. |
| `timelineEpisodes` | Su una pagina che mostra gli episodi ma non gli incidenti — o una pagina che raggruppa gli incidenti per episodio con **Mostra incidenti correlati negli episodi** disattivato — ciò che i tooltip e le finestre giornaliere delle barre elencano al posto degli incidenti raggruppati: ogni episodio dietro un incidente nella finestra delle barre, con solo `declaredAt` e i `monitors` della pagina di ciascuno dei suoi incidenti che la pagina mostrerebbe da solo. Vuoto su ogni altra pagina. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | Lo stesso per gli episodi di incidenti. Ogni episodio porta `monitors`, i monitor della pagina su cui ricadono gli incidenti mostrati, e, finché la pagina mostra anche gli incidenti, `incidents` (oppure `incidentIds` quando è raggruppato con **Mostra incidenti correlati negli episodi** disattivato). |
| `incidentListMode` | Come la pagina organizza i suoi incidenti ed episodi: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` o `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | Gli eventi di manutenzione in arrivo o in corso, le loro note pubbliche e i cambi di stato. |
| `timelineScheduledMaintenanceEvents` | Gli eventi di manutenzione nella finestra delle barre di disponibilità già iniziati, in corso o conclusi, per i tooltip delle barre e la finestra di dialogo di ogni giorno: quelli che la pagina mostra e che includono uno dei suoi monitor, ciascuno solo con i monitor della pagina. |
| `activeAnnouncements` | Gli annunci visibili adesso: iniziati e non ancora terminati. |

## Leggere il riepilogo

Il riepilogo è la panoramica ridotta a ciò che uno strumento di monitoraggio chiede a una pagina: lo stato di ogni risorsa, e se un evento di manutenzione in corso la riguarda. Resta piccolo per quanta cronologia mostri la pagina, ed è ciò che legge il [monitor di pagina di stato esterna](/docs/monitor/external-status-page-monitor#pagine-di-stato-oneuptime) di un altro OneUptime. Viene dalla stessa cache della panoramica, dopo le stesse regole di accesso.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

La risposta:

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

| Chiave | Nel riepilogo |
| --- | -------------- |
| `overallStatus` | Lo stato generale della pagina, come lo mostra il suo banner: `name`, `color` e `isOperational`. `null` quando la pagina mostra tutte le sue risorse come **Non monitorato**. |
| `resources` | Ogni risorsa che la pagina mostra, nel suo ordine: il suo `name` sulla pagina, il suo `groupName` con i gruppi sopra, il suo `currentStatus`, `isMonitored`, e `isUnderMaintenance`. |
| `activeIncidents` | Gli incidenti non risolti che la pagina mostra, ciascuno con gli `affectedResourceIds` delle risorse che riguarda. Su una pagina che mostra gli episodi ma non gli incidenti, i suoi episodi attivi, che la sua panoramica elenca come i suoi incidenti attivi. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | Gli eventi di manutenzione in corso e ancora in arrivo, ciascuno con i suoi `affectedResourceIds`. |

Il `currentStatus` di una risorsa è `null` quando la pagina non lo mostra, e quando `isMonitored` è `false`: niente controlla la risorsa, perché il monitoraggio del suo monitor è disattivato o tutti i monitor del suo gruppo di monitor lo hanno disattivato, quindi la pagina la mostra come **Non monitorato**, oppure niente l'ha ancora controllata, quindi la pagina la mostra come **Non ancora monitorato**. `isUnderMaintenance` è `true` finché un evento in corso nomina uno dei monitor della risorsa, o un monitor del suo gruppo di monitor, qualunque sia lo stato di quei monitor.

## Disponibilità in un intervallo di date

`POST /uptime/{statusPageId}` restituisce la disponibilità di ogni risorsa e gruppo della pagina tra due date. Entrambe le date sono facoltative:

| Campo | Predefinito | Note |
| ----- | ------- | ----- |
| `startDate` | 14 giorni fa | Una data e un'ora ISO 8601. |
| `endDate` | Adesso | Non deve precedere `startDate`. L'intervallo può coprire al massimo 90 giorni. |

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

La risposta:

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

| Chiave | Cosa contiene |
| --- | ------------- |
| `statusPageResourceUptimes` | Le risorse che non stanno in nessun gruppo, quelle che i visitatori vedono in cima alla pagina. |
| `groupUptimes` | Una voce per gruppo. `uptimePercent` e `currentStatus` di un gruppo coprono ogni risorsa sotto di esso, gruppi annidati compresi; il suo `statusPageResourceUptimes` elenca solo le risorse direttamente al suo interno. Ricostruisci l'albero con `parentStatusPageGroupId`. |
| `uptimePercent` | Arrotondato alla precisione propria della risorsa o del gruppo. `null` quando la risorsa o il gruppo non mostra una percentuale di disponibilità. |
| `currentStatus` | `null` quando la risorsa o il gruppo non mostra il suo stato attuale. |
| `isMonitored` | `false` quando la pagina mostra la risorsa come **Non monitorato**, e per un gruppo quando lo sono tutte le risorse sotto di esso. Il suo `currentStatus` è allora `null`. |

Il tempo conta come inattività quando il suo stato di monitor è uno degli stati **Conta come inattività** della pagina. Su una pagina con orario di servizio conta solo il tempo al suo interno, e la risposta lo indica con le stesse chiavi dello `statusPage` della panoramica.

## Incidenti, episodi, manutenzione e annunci

Ciascuno di questi endpoint, quelli degli elenchi come quelli del singolo elemento, risponde a `GET` oltre che a `POST`.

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

| Endpoint | Chiavi nella risposta |
| -------- | -------------------- |
| Incidenti | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Episodi | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Eventi di manutenzione | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Annunci | `announcements`, `statusPageResources`, `monitorsInGroup` |

Una richiesta per un singolo elemento risponde con le stesse chiavi, che contengono quel solo record.

## Errori

Un errore risponde con un codice di stato e un corpo JSON che ne spiega il motivo:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Stato | Quando |
| ------ | ---- |
| `400` | La richiesta chiede qualcosa che la pagina non mostra, come un elenco disattivato, l'intervallo della disponibilità supera i 90 giorni o finisce prima di iniziare, oppure l'intestazione `ApiKey` non è valida, è scaduta o è disattivata. |
| `401` | La pagina è privata e la richiesta non ha una sessione con accesso, una password né un'intestazione `ApiKey` per essa. Anche un ID ben formato che non appartiene a nessuna pagina di stato riceve `401`. |
| `402` | L'intestazione `ApiKey` appartiene a un progetto il cui piano non include le chiavi API. |
| `403` | La lista di IP consentiti della pagina non include l'indirizzo del chiamante. |
| `404` | L'ID non è ben formato, nessun dominio personalizzato verificato corrisponde, la pagina è archiviata oppure l'intestazione `ApiKey` appartiene a un altro progetto. Anche un episodio di cui nessun incidente è nella pagina riceve `404`. |
| `422` | L'intestazione `ApiKey` appartiene al progetto della pagina, ma non ha il permesso di leggere questa pagina di stato (oppure è esclusa da permessi limitati a etichette o da una regola di blocco). |

## Altri modi per leggere una pagina di stato

- **RSS.** Ogni pagina di stato serve `/rss`, un feed dei suoi incidenti ed episodi, annunci ed eventi di manutenzione, ciascuno datato come lo data la pagina, con gli incidenti organizzati come li organizza la pagina. Vedi [Il badge incorporabile e il feed RSS](/docs/status-pages/index#il-badge-incorporabile-e-il-feed-rss).
- **llms.txt.** Accanto a `/rss`, ogni pagina di stato serve `/llms.txt`, che indirizza gli agenti di IA verso il feed RSS e il JSON della panoramica.
- **MCP.** Gli agenti di IA possono leggere la pagina tramite il server MCP di OneUptime all'indirizzo `https://oneuptime.com/mcp`, senza chiave API, passando l'ID o il dominio della pagina come `statusPageIdOrDomain`. È attivo per impostazione predefinita; disattivalo con **Abilita server MCP** in **Avanzato → Condivisione e report** (nella scheda **MCP**) nel menu laterale della pagina. Vedi [Server MCP](/docs/ai/mcp-server).
- **L'API REST.** Per creare o modificare pagine di stato, risorse, iscritti e annunci, usa l'[API di OneUptime](/docs/api-reference/api-reference) con una chiave API.

## Passaggi successivi

:::cards
- [Panoramica delle pagine di stato](/docs/status-pages/index): Cosa mostra una pagina di stato e chi può vederla.
- [Risorse e gruppi della pagina di stato](/docs/status-pages/resources-and-groups): Le risorse e i gruppi che restituiscono questi endpoint.
- [Una pagina di stato per pubblico](/docs/status-pages/one-status-page-per-audience): Perché una pagina elenca un incidente che un'altra non elenca.
- [Branding e domini della pagina di stato](/docs/status-pages/branding-and-domains): Servi la pagina, e questi endpoint, sul tuo dominio.
:::
