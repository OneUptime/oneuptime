# Prometheus Alertmanager

Invia gli avvisi di [Prometheus Alertmanager](https://prometheus.io/docs/alerting/latest/alertmanager/) a OneUptime, così ogni avviso che scatta diventa un incidente che chiama il tuo team reperibile e si risolve quando l'avviso rientra. Alertmanager pubblica le sue notifiche su un ricevitore webhook, quindi non c'è nulla da installare né da una parte né dall'altra.

:::cards
- [Scegliere come OneUptime riceve gli avvisi](#scegliere-come-oneuptime-riceve-gli-avvisi): Un monitor di richieste in arrivo o un flusso di lavoro tuo.
- [Ricevere gli avvisi con un monitor](#ricevere-gli-avvisi-con-un-monitor): Un incidente per avviso, risolto al rientro.
- [Configurare Alertmanager](#configurare-alertmanager): Un ricevitore webhook e la route che lo usa.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Quando gli avvisi non arrivano o gli incidenti restano aperti.
:::

## Come funziona

```mermaid title="Da un avviso che scatta a un incidente"
flowchart TB
    rule["Una regola di<br/>Prometheus scatta"] --> group["Alertmanager<br/>raggruppa gli avvisi"]
    group --> post["Il ricevitore li<br/>invia a OneUptime"]
    post --> status{"Lo stato di<br/>ogni avviso"}
    status -->|"firing"| open["Incidente aperto,<br/>reperibile chiamato"]
    status -->|"resolved"| resolve["Incidente risolto"]
```

Prometheus valuta le tue regole di avviso e invia ad Alertmanager gli avvisi che scattano. Alertmanager li raggruppa per le etichette del `group_by` della tua route e invia ogni gruppo al ricevitore webhook come una notifica JSON. L'elenco `alerts` della notifica contiene ogni avviso del gruppo, ciascuno con il proprio `status`, `firing` o `resolved`, le sue etichette e annotazioni, e un `fingerprint` che lo identifica.

## Prima di iniziare

- Un Alertmanager di cui puoi modificare `alertmanager.yml` e che può raggiungere il tuo OneUptime via HTTPS.
- In OneUptime, il permesso di creare monitor, o flussi di lavoro se scegli quella strada.

## Scegliere come OneUptime riceve gli avvisi

Configura prima OneUptime: ti dà l'URL a cui invia Alertmanager.

| Strada | Usala quando |
| --- | --- |
| Un monitor di richieste in arrivo (consigliato) | Vuoi che ogni avviso sia un incidente che chiama la reperibilità e si risolve quando l'avviso rientra. Non c'è nulla da costruire. |
| Un flusso di lavoro con un trigger Webhook | Ti serve una logica tua: filtrare gli avvisi, rimodellarli o chiamare prima altri sistemi. Un flusso di lavoro apre un incidente per notifica, non per avviso, e non lo risolve al rientro. |

Entrambi ricevono lo stesso JSON dallo stesso ricevitore, quindi puoi iniziare con uno e passare all'altro in seguito cambiando un URL in `alertmanager.yml`.

## Ricevere gli avvisi con un monitor

Un [monitor di richieste in arrivo](/docs/monitor/incoming-request-monitor) ti dà un URL, e i suoi criteri decidono cosa fa ogni notifica.

:::steps
### Creare il monitor

Vai su **Monitor** e fai clic su **Crea monitor**. Scegli **Richiesta in arrivo** in **Tipo di monitor**, chiamalo `Alertmanager` e fai clic su **Avanti**.

### Dichiarare un incidente per ogni avviso che scatta

Nel passaggio **Criteri**, apri il primo criterio, quello che segna il monitor come offline. Imposta il suo filtro su **Corpo della Richiesta**, **Contiene**, `"status":"firing"`. Questo criterio dichiara già un incidente quando il suo filtro corrisponde. Compila l'incidente:

- **Titolo dell'incidente**: `{{requestBody.commonLabels.alertname}} on {{requestBody.commonLabels.instance}}`.
- **Gravità**: la gravità d'incidente che devono avere questi avvisi.
- **Policy di reperibilità**, in **Reperibilità**: le policy da chiamare.
- **Risoluzione automatica dell'incidente**, in **Altri campi**: lasciala attiva, com'è all'inizio. Senza, i rientri vengono ignorati e gli incidenti restano aperti.

### Aprire un incidente per avviso

Nello stesso criterio, apri **Impostazioni** e attiva **Raggruppa incidenti e avvisi per un campo del payload**. Compilalo come sotto, così ogni avviso ha il proprio incidente e il suo rientro lo risolve:

| Campo | Valore |
| --- | --- |
| **Apri un incidente separato per ogni…** | `requestBody.alerts[*].fingerprint` |
| **Campo che segnala il ripristino** | `requestBody.alerts[*].status` |
| **Valore che indica il ripristino** | `resolved` |

### Riportare il monitor online

Apri il secondo criterio, quello che segna il monitor come online, e imposta il suo filtro su **Corpo della Richiesta**, **Contiene**, `"status":"resolved"`.

### Copiare l'URL

Fai clic su **Crea monitor**. La pagina **Panoramica** del monitor mostra il suo **Heartbeat URL**. Copialo per Alertmanager:

```text
https://oneuptime.com/heartbeat/<secret key>
```

Un'installazione self-hosted ha il proprio host al posto di `oneuptime.com`.
:::

`[*]` legge ogni avviso di una notifica, quindi una notifica di tre avvisi può aprire tre incidenti. Di una notifica si leggono al massimo tanti avvisi quanti ne indica **Numero massimo di incidenti per richiesta** (`100` se non lo cambi). Quando più di 50 di loro hanno bisogno di un nuovo incidente insieme, i primi 50 ricevono il proprio, e per gli altri si apre un incidente in più: la descrizione li elenca, e si risolve con l'ultimo di loro. Lo `status` di ciascun avviso decide cosa succede al suo incidente: quando un avviso di una notifica si risolve e due scattano ancora, si chiude solo l'incidente dell'avviso risolto. Vedi [Ricevere avvisi da un altro sistema](/docs/monitor/incoming-request-monitor#ricevere-avvisi-da-un-altro-sistema) per cosa fa ogni impostazione.

> [!WARNING]
> Raggruppa per un valore che è proprio di ogni avviso. Il `fingerprint` di Alertmanager lo è: è un hash dell'intero insieme di etichette di un avviso. Gli avvisi che condividono un valore, come `requestBody.alerts[*].labels.alertname`, condividono un incidente. Resta aperto finché uno di essi nella notifica è ancora attivo. Ma OneUptime valuta ogni notifica da sola: con la route qui sotto, che invia ogni `instance` in una notifica propria, il rientro su un server risolve l'incidente mentre l'avviso è ancora attivo su un altro. Raggruppa per un'etichetta simile solo quando la tua route mette in una stessa notifica tutti gli avvisi che la condividono.

Su un cloud OpenStack, collega il monitor anche al cloud. Le impostazioni di un monitor di richieste in arrivo non nominano alcun cloud, quindi i suoi incidenti arriverebbero in **Incidenti** e non sul cloud. Apri **Panoramica → Risorse collegate** del monitor e aggiungi il cloud OpenStack: ogni incidente compare allora anche nella pagina **Incidenti** di quel cloud. [OpenStack per strumento di distribuzione](/docs/telemetry/openstack-deployment-tools) ha il receiver per ogni strumento che esegue un Alertmanager, nel punto da cui quello strumento lo legge.

## Dare un nome agli incidenti

Il titolo sopra legge le etichette che tutti gli avvisi della notifica condividono: `commonLabels` contiene quelle etichette, e `commonAnnotations` le annotazioni che condividono. Con la route qui sotto, che raggruppa per `alertname` e `instance`, ci sono entrambe. In **Descrizione**, dai all'incidente una **Descrizione dell'incidente** come questa:

```text
{{requestBody.commonAnnotations.summary}}

{{requestBody.commonAnnotations.description}}
Severity: {{requestBody.commonLabels.severity}}
Alertmanager: {{requestBody.externalURL}}
```

- Anche la chiave di raggruppamento è una variabile, che prende il nome dall'ultimo segmento del suo percorso: `{{fingerprint}}`. È un hash, quindi non dice nulla a chi risponde.
- `{{requestBody.alerts[0].annotations.summary}}` legge il primo avviso della notifica, che non è sempre l'avviso per cui è stato aperto l'incidente.
- Un riferimento a un campo che la notifica non ha viene lasciato com'è scritto, parentesi graffe comprese, invece di essere svuotato.

Vedi [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating) per tutte le variabili che puoi usare.

## Configurare Alertmanager

:::steps
### Aggiungere un ricevitore webhook

In `alertmanager.yml`, aggiungi un ricevitore che invii all'URL che hai copiato e rendilo il ricevitore della route:

```yaml title="alertmanager.yml"
route:
  receiver: oneuptime
  group_by: ["alertname", "instance"]

receivers:
  - name: oneuptime
    webhook_configs:
      - url: "https://oneuptime.com/heartbeat/<secret key>"
        send_resolved: true
```

`send_resolved: true` è il valore predefinito di Alertmanager, scritto perché resti attivo: senza, OneUptime non sa mai che un avviso è rientrato. Alertmanager invia `Content-Type: application/json`, che serve al monitor per leggere i campi di una notifica.

### Ricaricare Alertmanager

Ricarica la configurazione o riavvia Alertmanager:

```bash
curl -X POST http://localhost:9093/-/reload
```
:::

La route mantiene i tempi predefiniti di Alertmanager. Attende `30s` prima di inviare un nuovo gruppo (`group_wait`), `5m` prima di inviare di nuovo un gruppo che contiene nuovi avvisi (`group_interval`) e `4h` prima di ripetere una notifica che non è cambiata (`repeat_interval`).

## Provarlo

Invia a OneUptime una notifica di due avvisi che scattano, come farebbe Alertmanager:

```bash
curl -X POST "https://oneuptime.com/heartbeat/<secret key>" \
  -H "Content-Type: application/json" \
  -d '{
    "version": "4",
    "status": "firing",
    "receiver": "oneuptime",
    "groupLabels": { "alertname": "DiskFull", "instance": "web-1" },
    "commonLabels": { "alertname": "DiskFull", "instance": "web-1", "severity": "critical" },
    "commonAnnotations": { "summary": "Disk almost full on web-1" },
    "externalURL": "http://alertmanager:9093",
    "alerts": [
      {
        "status": "firing",
        "labels": { "alertname": "DiskFull", "instance": "web-1", "severity": "critical", "device": "/dev/sda1" },
        "fingerprint": "a1b2c3d4e5f60001"
      },
      {
        "status": "firing",
        "labels": { "alertname": "DiskFull", "instance": "web-1", "severity": "critical", "device": "/dev/sdb1" },
        "fingerprint": "a1b2c3d4e5f60002"
      }
    ]
  }'
```

Si aprono due incidenti, uno per `fingerprint`, ciascuno intitolato `DiskFull on web-1` e poi ciò che li distingue, come in `DiskFull on web-1 - Fingerprint: a1b2c3d4e5f60001`. Invia la stessa richiesta con ogni `status` impostato su `resolved` ed entrambi si risolvono.

Per provare l'intero percorso da Alertmanager, fai scattare un avviso con `amtool`. Alertmanager lo invia dopo `group_wait`, poi invia il suo rientro quando l'avviso scade qualche minuto dopo:

```bash
amtool alert add test_alert severity=warning \
  --annotation=summary="Test from Alertmanager" \
  --alertmanager.url=http://localhost:9093
```

## Ricevere gli avvisi con un flusso di lavoro

Usa un [flusso di lavoro](/docs/workflows/index) quando ti servono passaggi tuoi tra Alertmanager e l'incidente.

:::steps
### Creare il flusso di lavoro

Vai su **Flussi di lavoro**, fai clic su **Crea flusso di lavoro**, poi su **Parti da zero**. Chiamalo `Alertmanager alerts` e fai clic su **Crea flusso di lavoro**.

### Aggiungere il trigger Webhook

Fai clic sul blocco tratteggiato **Scegli cosa avvia questo flusso di lavoro** e scegli **Webhook**. Fai clic sul trigger, poi su **Copia URL**, e usa quell'URL nel ricevitore di `alertmanager.yml`.

### Verificare che la notifica stia scattando

Fai clic su **Aggiungi componente**, aggiungi un blocco **Se / Altrimenti** e collegaci il punto **Uscita** del trigger. Imposta **Valore da verificare** su `{{local.components.webhook-1.returnValues.request-body.status}}`, **Confronto** su **è uguale a** e **Confronta con** su `firing`.

### Dichiarare l'incidente

Aggiungi un blocco **Crea: Incidente (un record)** e collegaci il lato **Sì** del blocco **Se / Altrimenti**. In **Modello di incidente**, scegli un modello che imposti la gravità e le policy di reperibilità da chiamare (vedi [Modelli di incidenti](/docs/incidents/settings#modelli-di-incidenti)). In **Oggetto JSON**, imposta ciò che arriva da Alertmanager:

```json
{
  "title": "{{local.components.webhook-1.returnValues.request-body.commonLabels.alertname}}",
  "description": "{{local.components.webhook-1.returnValues.request-body.commonAnnotations.summary}}\nAlertmanager: {{local.components.webhook-1.returnValues.request-body.externalURL}}"
}
```

Senza un modello, **Oggetto JSON** deve contenere anche `incidentSeverityId`, l'ID di una delle gravità d'incidente del progetto.

### Attivare il flusso di lavoro

Attiva **Abilitato** in cima al **Costruttore**. Un flusso di lavoro disattivato risponde ad Alertmanager con `400`.
:::

Un'esecuzione gestisce una notifica, quindi dichiara un solo incidente, qualunque sia il numero di avvisi della notifica. Una notifica `resolved` prende il lato **No** del blocco **Se / Altrimenti**, dove non è collegato nulla, quindi l'esecuzione finisce lì. Per un incidente per avviso, risolto al rientro, usa il monitor.

## Sorvegliare Alertmanager stesso

Nessuna delle due strade si accorge quando Prometheus o Alertmanager smettono di funzionare: non ricevere avvisi sembra esattamente che vada tutto bene. Invia quindi un avviso che scatta sempre a un secondo monitor, che dichiara un incidente quando quell'avviso smette di arrivare. [kube-prometheus-stack](https://github.com/prometheus-community/helm-charts/tree/main/charts/kube-prometheus-stack) include un avviso così, chiamato `Watchdog`. Su un Prometheus semplice, aggiungi una regola di avviso chiamata `Watchdog` la cui espressione è sempre vera, come `vector(1)`.

:::steps
### Creare il monitor watchdog

Crea un secondo monitor di richieste in arrivo, chiamato `Alertmanager watchdog`. Imposta il filtro del suo primo criterio, quello che segna il monitor come offline, su **Richiesta in arrivo**, **Non ricevuto in minuti**, `10`, e il filtro del suo secondo criterio su **Richiesta in arrivo**, **Ricevuto in minuti**, `10`. La dashboard li scrive entrambi così. Copia l'**Heartbeat URL** del nuovo monitor.

### Indirizzarvi l'avviso watchdog

Aggiungi un ricevitore per l'URL del monitor watchdog e una route che gli invii `Watchdog` ogni cinque minuti. Una route figlia viene controllata prima del ricevitore del suo genitore, quindi `Watchdog` va al monitor watchdog e tutti gli altri avvisi vanno ancora al primo:

```yaml title="alertmanager.yml"
route:
  receiver: oneuptime
  group_by: ["alertname", "instance"]
  routes:
    - receiver: oneuptime-watchdog
      matchers:
        - alertname = "Watchdog"
      group_wait: 0s
      group_interval: 5m
      repeat_interval: 5m

receivers:
  - name: oneuptime
    webhook_configs:
      - url: "https://oneuptime.com/heartbeat/<secret key>"
        send_resolved: true
  - name: oneuptime-watchdog
    webhook_configs:
      - url: "https://oneuptime.com/heartbeat/<watchdog secret key>"
```
:::

Quando l'avviso watchdog non arriva da dieci minuti, il monitor watchdog va offline e dichiara un incidente. La notifica watchdog successiva riporta il monitor online e risolve l'incidente.

## Risoluzione dei problemi

:::details Non arriva nulla in OneUptime
- Cerca nel log di Alertmanager gli errori di consegna al ricevitore.
- Il monitor risponde `200` subito, prima di controllare qualsiasi cosa, anche con una chiave segreta errata. Guarda la timeline del monitor per vedere se le notifiche arrivano.
- Un flusso di lavoro disattivato risponde `400`. Attiva **Abilitato** in cima al suo **Costruttore**.
:::

:::details Gli incidenti si aprono ma non vengono mai risolti
- Verifica che nessun ricevitore imposti `send_resolved: false`: in quel caso Alertmanager non invia mai un rientro.
- L'incidente del criterio ha bisogno di **Risoluzione automatica dell'incidente**, in **Altri campi**.
- **Campo che segnala il ripristino** deve essere `requestBody.alerts[*].status`, e **Valore che indica il ripristino** esattamente `resolved`. Il confronto distingue maiuscole e minuscole.
- Un rientro saltato perché troppe notifiche erano in attesa (vedi sotto) lascia il suo incidente aperto per sempre: Alertmanager ripete gli avvisi che scattano, ma mai un rientro. Risolvi quell'incidente a mano.
:::

:::details Non si apre nessun incidente
I percorsi di raggruppamento devono iniziare con `requestBody.`, e solo il primo `[*]` di un percorso legge un elenco. Un percorso che viola una delle due regole non corrisponde a nulla, senza alcun errore.
:::

:::details Un solo incidente per una notifica piena di avvisi
Hai raggruppato per un'etichetta che è uguale per tutti gli avvisi di una notifica, di solito un'etichetta del `group_by` della tua route. Raggruppa invece per `requestBody.alerts[*].fingerprint`.
:::

:::details L'incidente mostra un riferimento invece di un valore
Un riferimento a un campo che la notifica non ha viene lasciato com'è scritto, parentesi graffe comprese. Le regole impostano annotazioni diverse, quindi usa i campi che impostano le tue regole: in `commonAnnotations`, o nelle `annotations` di ogni avviso.
:::

:::details Troppi incidenti
Raggruppa la tua route per meno etichette, o aumenta `group_interval`, così Alertmanager invia insieme gli avvisi correlati. Abbassare **Numero massimo di incidenti per richiesta** limita gli incidenti di una notifica, ma gli avvisi attivi oltre il limite non ne aprono nessuno, quindi nessuno viene avvertito.
:::

:::details Una raffica di notifiche
Un monitor il cui criterio raggruppa per un campo, come lo imposta questa guida, valuta ogni notifica che riceve, una alla volta e nell'ordine in cui sono arrivate, quindi una raffica di avvisi scattati e risolti apre e risolve l'incidente di ogni avviso. Fino a 1.000 notifiche, o 16 MB, attendono di essere valutate; oltre, le più vecchie in attesa vengono saltate, e la scheda **Riepilogo del monitor** dice quante. Aumenta `group_wait` e `group_interval` per inviare meno notifiche, più grandi. Un monitor senza raggruppamento valuta solo la notifica più recente che lo attende.
:::

## Sicurezza

- **Tratta l'URL come una password.** Chiunque lo abbia può aprire incidenti. Se trapela, reimpostalo: **Reimposta la chiave segreta della richiesta in arrivo** nella pagina **Impostazioni** del monitor, o **Reimposta URL** nel trigger **Webhook** del flusso di lavoro. Poi aggiorna l'`url` del ricevitore in `alertmanager.yml`.
- **Self-hosted?** Consenti ad Alertmanager di raggiungere il tuo OneUptime via HTTPS attraverso il tuo firewall.

## Prossimi passi

:::cards
- [Monitor richieste in arrivo](/docs/monitor/incoming-request-monitor): Ogni impostazione del monitor che riceve i tuoi avvisi.
- [Grafana](/docs/integrations/grafana): La stessa configurazione, per gli avvisi di Grafana.
- [Regole di escalation](/docs/on-call/escalation-rules): Decidi chi chiama una policy di reperibilità, e quando.
- [Panoramica delle integrazioni](/docs/integrations/index): Gli altri strumenti che puoi collegare.
:::
