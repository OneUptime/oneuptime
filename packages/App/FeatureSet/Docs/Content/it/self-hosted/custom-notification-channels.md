# Canali di notifica personalizzati

Un canale personalizzato invia gli avvisi di reperibilità a un servizio che gestisci tu: l'app della tua azienda, un sistema di cercapersone o un gateway che controlla ciò che esce dalla tua rete. Lo aggiungi una sola volta, per l'intero server, e chiunque può essere avvisato tramite esso senza configurare nulla. Nell'Admin Dashboard si chiamano **Canali personalizzati**.

> [!NOTE]
> I canali personalizzati fanno parte della [Enterprise Edition di OneUptime](/docs/self-hosted/enterprise) e richiedono una licenza Enterprise che li includa. La Community Edition non ha la pagina **Canali personalizzati** e non invia nulla a nessun canale. Vedi [Senza licenza](#senza-licenza).

:::cards
- [Aggiungere un canale](#aggiungere-un-canale): Un nome, un URL e un segreto di firma.
- [Cosa riceve il tuo servizio](#cosa-riceve-il-tuo-servizio): Una richiesta JSON firmata per persona e per avviso.
- [Agire su un avviso](#agire-su-un-avviso): Confermarlo, escalarlo o risolverlo dalla tua app.
- [Consegna e nuovi tentativi](#consegna-e-nuovi-tentativi): Cosa succede quando il tuo servizio non risponde.
- [Altre notifiche](#altre-notifiche): Notifiche ai proprietari, note e turni, per chi le vuole.
- [Senza licenza](#senza-licenza): Cosa si ferma e cosa viene conservato.
:::

## Come funziona

```mermaid title="Un avviso tramite un canale personalizzato"
flowchart TB
    OneUptime["OneUptime"]
    Service["Il tuo servizio"]
    App["La tua app"]
    OneUptime -->|"richiesta JSON firmata"| Service
    Service -->|"notifica"| App
    App -->|"Conferma, Escala, Risolvi"| Service
    Service -->|"POST al link dell'azione"| OneUptime
```

Quando una policy di reperibilità avvisa qualcuno e la sua regola di reperibilità usa il canale, OneUptime invia una richiesta all'URL del canale. La richiesta dice per chi è l'avviso (nome ed e-mail) e di cosa si tratta, e contiene i link che il tuo servizio chiama quando la persona lo conferma, lo escala o lo risolve nella tua app.

## Aggiungere un canale

1. Nell'Admin Dashboard apri **Impostazioni**, poi **Notifiche > Canali personalizzati** nel menu laterale (**Notifiche** è inizialmente chiuso), e seleziona **Add**.
2. Nel passaggio **Channel**, compila:
   - **Nome**: ciò che le persone vedono nei loro metodi di notifica e nelle regole di reperibilità, per esempio `CorpoApp`.
   - **Webhook URL**: dove OneUptime invia ogni avviso. Può trovarsi nella tua rete privata.
   - **Segreto di firma**: OneUptime ne crea uno per te. Copialo nel tuo servizio, che controlla ogni richiesta con questo segreto. Puoi rivederlo modificando il canale.
3. Nel passaggio **Delivery**, salva, poi seleziona **Invia test** per inviare al tuo servizio una [richiesta di test](#richieste-di-test).

Nel passaggio **Delivery**, **Page everyone through this channel** è attivo. OneUptime aggiunge allora il canale alle regole di reperibilità di tutti in ogni progetto, e alle regole di chiunque entri in un progetto in seguito, e lo usa per raggiungere un reperibile che non ha alcuna regola per ciò che è scattato. Disattivalo per lasciare che ognuno aggiunga il canale alle proprie regole.

Le persone vedono il canale in **Impostazioni utente**, poi **Metodi di notifica**, poi **Canali personalizzati**, con un pulsante **Invia test**, e lo scelgono nelle loro regole di reperibilità come `Custom Channel: CorpoApp`. Non devono configurare nulla: il tuo servizio sa per chi è ogni avviso.

Per smettere di inviare senza cambiare le regole di nessuno, scegli **Disattiva** nel menu ⋯ del canale, oppure modifica il canale e disattiva **Attivato**; **Attiva** nello stesso menu lo riaccende. Gli avvisi che sarebbero andati al canale vengono annotati nel log di reperibilità come non inviati. Quando lo riattivi, chi è entrato in un progetto mentre era spento riceve il canale, se **Page everyone through this channel** è attivo; le regole di tutti gli altri restano come sono. Eliminare un canale elimina tutte le regole di reperibilità che lo usano.

## Cosa riceve il tuo servizio

Ogni avviso è una richiesta `POST` con un corpo JSON:

| Intestazione | Cosa contiene |
| --- | --- |
| `Content-Type` | `application/json` |
| `X-OneUptime-Event` | L'evento, per esempio `on-call.incident.created` |
| `X-OneUptime-Signature` | `sha256=` seguito dall'HMAC-SHA256 esadecimale del corpo grezzo, calcolato con il segreto di firma del canale |

```json title="Un avviso per un incidente"
{
  "version": 1,
  "event": "on-call.incident.created",
  "notificationId": "5f2c8a1e-6b1d-4c3a-9e7f-2a4b6c8d0e1f",
  "sentAt": "2026-10-27T03:14:15.000Z",
  "channel": { "id": "0b7e…", "name": "CorpoApp" },
  "title": "New Incident INC-42: API latency high",
  "message": "A new incident has been created: INC-42 (API latency high) in Agency A. Click to view details.",
  "project": { "id": "8d1f…", "name": "Agency A" },
  "team": { "id": "2c9a…", "name": "SRE" },
  "user": { "id": "4e6b…", "name": "Jane Tan", "email": "jane@example.com" },
  "recordType": "incident",
  "record": {
    "id": "9a3c…",
    "number": "INC-42",
    "title": "API latency high",
    "description": "p95 latency above 2 seconds for 5 minutes.",
    "severity": "Critical",
    "state": "Created",
    "url": "https://oneuptime.example.com/dashboard/8d1f…/incidents/9a3c…"
  },
  "onCallPolicy": { "id": "1d4e…", "name": "Primary" },
  "escalationRule": { "id": "7b2f…", "name": "Level 1" },
  "isPageAgain": false,
  "isObserverPage": false,
  "actions": {
    "acknowledge": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…",
    "escalate": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/escalate?token=…",
    "resolve": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/resolve?token=…"
  }
}
```

| Campo | Cos'è |
| --- | --- |
| `version` | `1`. A questa versione si aggiungono soltanto campi. |
| `event` | `on-call.incident.created`, `on-call.alert.created`, `on-call.incidentEpisode.created`, `on-call.alertEpisode.created`, `notification` per le [altre notifiche](#altre-notifiche), oppure `test` |
| `notificationId` | Uno per persona e per avviso. Usalo per scartare una richiesta già gestita. |
| `title`, `message` | Pronti da mostrare, come li mostrerebbe una notifica push |
| `user` | Per chi è l'avviso. Trova il suo account nella tua app tramite `email` o `id`. |
| `team` | Il team tramite cui la persona è stata avvisata, oppure `null` se è stata avvisata direttamente |
| `recordType`, `record` | Di cosa tratta l'avviso: un `incident`, `alert`, `incidentEpisode` o `alertEpisode` |
| `onCallPolicy`, `escalationRule` | La policy e il livello che l'hanno avvisata |
| `isPageAgain` | `true` quando l'elemento è stato confermato tempo fa e non è ancora risolto |
| `isObserverPage` | `true` quando la persona è chiamata come osservatore: viene tenuta informata mentre altri rispondono. Confermare la chiamata dice solo che l'ha vista |
| `actions` | I link che il tuo servizio chiama per [agire sull'avviso](#agire-su-un-avviso) |

Un avviso a più persone è una richiesta per persona, ognuna con i link propri di quella persona, così OneUptime sa chi ha risposto. Titolo, messaggio e descrizione insieme sono limitati a 16.384 caratteri; una descrizione più lunga viene tagliata e termina con «… (truncated — see OneUptime for the full text)».

### Verificare la firma

Calcola l'HMAC del corpo grezzo della richiesta, prima di analizzarlo, e confrontalo con l'intestazione:

```javascript title="Node.js"
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" + crypto.createHmac("sha256", secret).update(rawBody).digest("hex");
  const received = String(signatureHeader || "");

  return (
    received.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(received), Buffer.from(expected))
  );
}
```

## Agire su un avviso

Quando la persona preme un pulsante nella tua app, il tuo servizio invia una richiesta `POST` al link corrispondente in `actions`. Non serve alcuna chiave API: ogni link porta un token per quel solo avviso, valido 7 giorni, e l'azione viene registrata come eseguita dalla persona avvisata.

| Azione | Cosa fa |
| --- | --- |
| `acknowledge` | Conferma il suo avviso e, con esso, l'incidente, l'avviso o l'episodio |
| `escalate` | La persona non può occuparsene: avvisa subito il livello successivo della policy di reperibilità e smette di avvisarla |
| `resolve` | Risolve l'incidente, l'avviso o l'episodio, se i permessi della persona lo consentono |

```bash title="Riconoscere un avviso"
curl -X POST "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…"
```

La risposta dice cosa è successo, con parole che la tua app può mostrare così come sono:

```json title="La risposta"
{
  "action": "acknowledge",
  "result": "acknowledged",
  "message": "Acknowledged."
}
```

`result` è uno tra `acknowledged`, `alreadyAcknowledged`, `escalated`, `notEscalated`, `resolved` e `alreadyResolved`. Un link scaduto o errato viene rifiutato con uno stato 4xx e un messaggio.

## Altre notifiche

Gli avvisi non sono le uniche notifiche che le persone ricevono: OneUptime le informa anche quando un incidente di cui sono proprietarie cambia stato, quando viene pubblicata una nota, quando inizia il loro turno di reperibilità, e altro ancora. Ognuno sceglie dove va ciascuna di queste in **Impostazioni utente > Impostazioni notifiche**, che ha una colonna **Canali personalizzati** finché un canale è attivo. È disattivata per tutti finché ognuno non la attiva.

Una notifica va a ogni canale attivo, come una richiesta per canale, con `event` impostato a `notification`:

```json title="Una notifica"
{
  "version": 1,
  "event": "notification",
  "notificationId": null,
  "sentAt": "2026-10-27T03:20:00.000Z",
  "channel": { "id": "0b7e…", "name": "CorpoApp" },
  "title": "Incident INC-42 acknowledged",
  "message": "Incident INC-42 (API latency high) was acknowledged in Agency A.",
  "project": { "id": "8d1f…", "name": "Agency A" },
  "team": null,
  "user": { "id": "4e6b…", "name": "Jane Tan", "email": "jane@example.com" },
  "recordType": null,
  "record": null,
  "onCallPolicy": null,
  "escalationRule": null,
  "isPageAgain": false,
  "isObserverPage": false,
  "actions": null,
  "notificationType": "Send incident state changed notification when I am the owner of the incident",
  "url": "https://oneuptime.example.com/dashboard/8d1f…/incidents/9a3c…"
}
```

`title` e `message` sono ciò che direbbe la notifica push della persona. `notificationType` indica l'impostazione per cui è stata inviata, e `url` rimanda a ciò di cui si tratta, oppure è `null`. Non c'è nulla su cui agire, quindi `actions` è `null`.

## Consegna e nuovi tentativi

Una richiesta conta come consegnata quando il tuo servizio risponde con uno stato 2xx entro 10 secondi. Una richiesta senza risposta, o a cui ha risposto con 408, 429 o uno stato 5xx, viene inviata di nuovo dopo 1 secondo e dopo altri 4 secondi: tre tentativi in tutto. Con qualsiasi altro stato 4xx non viene inviata di nuovo. L'esito di ogni messaggio è contato nelle [Metriche di consegna delle notifiche](/docs/self-hosted/notification-delivery-metrics), per ID e nome del canale.

L'esito di ogni tentativo compare nel log di reperibilità della persona, con il nome del canale e lo stato con cui ha risposto il tuo servizio, mai l'URL. Un avviso non consegnato non ferma la policy di reperibilità: se nessuno conferma, viene escalato come di consueto. Tieni una regola e-mail o SMS più avanti nelle tue regole se il tuo servizio è l'unico modo per raggiungere le persone.

### Quando un canale smette di consegnare

Nella pagina **Canali personalizzati**, lo **Stato** di ogni canale indica come vanno i suoi avvisi. **In errore** indica da quando non vengono consegnati, e perché: lo stato con cui ha risposto il tuo servizio, come HTTP 503, oppure che non ha risposto in tempo, ha rifiutato la connessione, ha un nome host che non viene trovato o un certificato TLS che OneUptime rifiuta. **Funziona** indica quando un avviso è stato consegnato l'ultima volta, e **Non testato** che nessun avviso o test è ancora passato per il canale. Non indica mai l'URL.

Finché un canale attivo è in errore, Integrità di OneUptime nell'Admin Dashboard lo elenca, come qualcosa da correggere quando avvisa tutti. Gli amministratori principali vengono avvisati dalle loro [Notifiche di interruzione](/docs/emails/email-providers#essere-avvisati-quando-lemail-o-le-sonde-si-fermano), e ancora una volta quando i canali tornano a consegnare.

Il prossimo avviso o **Invia test** che va a buon fine lo cancella. Salvare un altro URL o un altro segreto di firma riporta il canale a **Non testato**.

## Richieste di test

**Invia test**, nella pagina dell'Admin Dashboard o nei metodi di notifica di una persona, invia una richiesta con `event` impostato a `test`, la persona che l'ha premuto come `user`, e `notificationId`, `record` e `actions` impostati a `null`. Usalo per provare il tuo servizio prima che arrivi un avviso vero.

## Trasporto tramite broker MQTT

Oltre ai webhook HTTP, un canale personalizzato può pubblicare direttamente su un broker **MQTT** interno (come Mosquitto, EMQX, HiveMQ o VerneMQ) senza installare un bridge sidecar da HTTP a MQTT.

1. In **Admin Dashboard > Impostazioni > Notifiche > Canali personalizzati**, seleziona **Aggiungi** e imposta **Trasporto** su **Broker MQTT**.
2. Nel passaggio **Broker MQTT**, configura:
   - **URL del broker**: un indirizzo `mqtt://`, `mqtts://`, `ws://` o `wss://` (gli indirizzi di rete privata seguono l'allowlist di OneUptime per i webhook verso le reti private).
   - **Modello di topic**: il valore predefinito è `oneuptime/pages/{{user.email}}`. Le variabili supportate sono `{{user.id}}`, `{{user.email}}`, `{{project.id}}`, `{{event}}`, `{{recordType}}` e `{{channel.id}}`. I valori interpolati vengono ripuliti automaticamente dai caratteri jolly di MQTT (`+`, `#`), dalle barre (`/`) e dai caratteri di controllo.
   - **Nome utente** e **Password**: credenziali facoltative del broker, salvate cifrate a riposo.
3. Espandi **Altri campi** per impostare **Livello QoS** (`0`, `1` predefinito, o `2`), **Mantieni messaggi**, **Prefisso ID client**, **Certificato client (PEM)** / **Chiave privata client (PEM)** per il TLS reciproco (mTLS), e un **Certificato CA (PEM)** facoltativo per ogni canale, considerato attendibile insieme a `ssl.trustedCaBundle` / `NODE_EXTRA_CA_CERTS` del cluster.

OneUptime pubblica esattamente lo stesso payload JSON canonico v1 (compresi gli URL `actions.acknowledge`, `actions.escalate` e `actions.resolve`, con una firma valida per 7 giorni). Sui broker MQTT 5.0, `X-OneUptime-Signature` (`sha256=<hex>`) e `X-OneUptime-Event` vengono allegati come proprietà utente di MQTT 5.0 (User Properties), così i sottoscrittori possono verificare l'autenticità con lo stesso controllo HMAC-SHA256 dei webhook HTTP. Con i broker che non supportano MQTT 5.0, OneUptime passa automaticamente a MQTT 3.1.1.

Per i dispositivi Android regolamentati o degooglizzati, su cui Google Play Services, Firebase/FCM e i runtime multipiattaforma sono vietati, vedi il [modello Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), verificabile, pronto per l'MDM e scritto in puro Kotlin (supporta TLS/mTLS con una CA interna, la verifica HMAC di `X-OneUptime-Signature`, la configurazione gestita con `app_restrictions.xml` e le azioni di notifica Riconosci, Escala e Risolvi con 1 tocco, senza salvare chiavi API sul dispositivo).

## Senza licenza

I canali personalizzati funzionano durante la prova di 14 giorni della Enterprise Edition e il periodo di tolleranza di 30 giorni dopo la scadenza di una licenza. Dopo, o con una licenza che non li include:

- **Non viene inviato nulla a nessun canale personalizzato.** Un avviso che sarebbe andato a un canale viene annotato nel log di reperibilità della persona come non inviato, e così anche un test.
- **I canali non vengono più proposti.** Spariscono dai metodi di notifica, dalle regole di reperibilità e dalle impostazioni delle notifiche delle persone, e la prontezza e il ripiego smettono di contarli.
- **La conformità dei team non verifica i canali personalizzati.** Una regola di conformità di un team che richiede un canale personalizzato mostra **Non verificato**, e i membri non vengono verificati su di essa finché un canale personalizzato non può di nuovo recapitare un avviso.
- **La pagina è di sola lettura.** Puoi vedere ed eliminare i canali, ma non aggiungerli né modificarli, e nessuno può indirizzare una regola o un'impostazione delle notifiche verso uno di essi.
- **Non viene eliminato nulla.** I canali, e le regole di reperibilità e le impostazioni che li usano, vengono conservati.

Tutto riprende appena una licenza viene attivata, senza riavvio. Chi è entrato in un progetto mentre i canali personalizzati erano fermi non riceve nelle sue regole un canale che avvisa tutti: può aggiungerlo da sé.
