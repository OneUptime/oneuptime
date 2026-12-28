# Trigger del flusso di lavoro

Un trigger è il primo blocco di un flusso di lavoro: decide quando il flusso di lavoro viene eseguito. Ogni flusso di lavoro ha esattamente un trigger. Puoi scegliere tra sei tipi.

:::cards
- [Manuale](#manual): Avvia il flusso di lavoro dal Costruttore o da un altro flusso di lavoro.
- [Pianificazione](#schedule): Eseguilo con una pianificazione ricorrente, scritta come espressione cron.
- [Webhook](#webhook): Lascia che un altro sistema lo avvii chiamando un URL.
- [Email in arrivo](#incoming-email): Avvialo con ogni email inviata al suo indirizzo.
- [Huntress](#huntress): Avvialo per ogni evento che Huntress invia su un rapporto di incidente.
- [Trigger di eventi OneUptime](#trigger-di-eventi-oneuptime): Reagisci quando un record viene creato, aggiornato o eliminato.
:::

Per aggiungere il trigger, fai clic sul blocco tratteggiato **Scegli cosa avvia questo flusso di lavoro** sulla tela di un nuovo flusso di lavoro. Per cambiarlo, elimina il blocco del trigger e il blocco tratteggiato ricompare. Vedi [Creare un flusso di lavoro](/docs/workflows/authoring#aggiungere-blocchi).

## Quale trigger usare?

| Se vuoi…                                       | Scegli                      |
| ---------------------------------------------- | --------------------------- |
| Fare clic su un pulsante per eseguire il flusso di lavoro | **Manuale**               |
| Eseguirlo con una pianificazione ricorrente    | **Pianificazione**          |
| Far inviare dati da un altro sistema           | **Webhook**                 |
| Avviarlo da un'email                           | **Email in arrivo**          |
| Agire sui rapporti di incidente di Huntress    | **Report di incidente Huntress** |
| Reagire a qualcosa all'interno di OneUptime    | **Evento OneUptime**        |

Un flusso di lavoro può avere un solo trigger. Se ti servono due modi per avviare la stessa automazione, costruisci la logica condivisa in un flusso di lavoro con un trigger **Manuale** e avvialo da due flussi di lavoro «involucro» leggeri con un blocco **Esegui un altro flusso di lavoro**.

## Manual

Esegui il flusso di lavoro quando vuoi: fai clic su **Esegui flusso di lavoro** nella pagina **Costruttore**, compila il **JSON** del trigger, fai clic su **Esegui manualmente il flusso di lavoro** e conferma con **Esegui**. Anche un altro flusso di lavoro può avviarlo, con un blocco **Esegui un altro flusso di lavoro**.

Ideale per: automazioni con un clic per cui vuoi un pulsante, come «ruota questa chiave» o «invia un avviso di prova», e logica che condividi tra flussi di lavoro.

**Returns**: **JSON** — ciò con cui è stata avviata l'esecuzione.

- Da **Esegui flusso di lavoro**, è il JSON che hai scritto. Per leggerne un campo, aggiungi il nome del campo al riferimento, come in `{{local.components.manual-1.returnValues.value.name}}`.
- Da un blocco **Esegui un altro flusso di lavoro**, ogni chiave degli **Argomenti** del blocco è un valore a sé. Con `{"customerId": "42"}`, un blocco successivo legge `{{local.components.manual-1.returnValues.customerId}}`, dove `manual-1` è l'ID del trigger Manual.

## Schedule

Esegui il flusso di lavoro con una pianificazione ricorrente. Imposta la frequenza in **Pianifica alle**: scegli una delle **Common schedules**, scrivi un'espressione **Custom cron** o scegli una **Variabile** che ne contenga una. Sotto il campo, la pianificazione viene descritta a parole con le sue **Prossime esecuzioni**.

Ideale per: pulizia notturna, sincronizzazione oraria, report settimanali.

Gli orari sono in UTC, quindi converti dal tuo fuso orario quando scegli l'ora. Le cinque parti di un'espressione cron sono il minuto, l'ora, il giorno del mese, il mese e il giorno della settimana:

| Espressione   | Viene eseguito                         |
| ------------- | -------------------------------------- |
| `*/5 * * * *` | Ogni 5 minuti.                         |
| `0 * * * *`   | Ogni ora, allo scoccare dell'ora.      |
| `0 0 * * *`   | Ogni giorno a mezzanotte UTC.          |
| `0 9 * * 1-5` | Ogni giorno feriale alle 9:00 UTC.     |
| `0 9 * * 1`   | Ogni lunedì alle 9:00 UTC.             |

Finché il flusso di lavoro è disattivato non viene pianificato nulla. Una pianificazione **Variabile** legge una variabile del flusso di lavoro o globale, come `{{local.variables.schedule}}`. Un nuovo valore salvato nella variabile cambia subito la pianificazione, senza salvare il flusso di lavoro. Se non risulta un'espressione cron valida, il flusso di lavoro mantiene la pianificazione che aveva, e una riga **Non pianificata** nel suo elenco delle esecuzioni spiega perché. Una variabile eliminata lascia la pianificazione com'è.

Un orario pianificato che arriva mentre OneUptime è fermo, o mentre la sua coda è piena, non va perso: il flusso di lavoro viene eseguito una volta appena può, per quanti dei suoi orari siano passati. Un flusso di lavoro che in quel momento era disattivato, o aveva un'altra pianificazione, non viene eseguito per esso.

Per provare il flusso di lavoro senza aspettare la pianificazione, fai clic su **Esegui flusso di lavoro** nel **Costruttore**: avvia subito un'esecuzione.

## Webhook

OneUptime assegna al flusso di lavoro un URL tutto suo. Qualsiasi cosa chiami l'URL avvia il flusso di lavoro, passandogli gli header, i parametri di query e il corpo della richiesta.

Ideale per: ricevere in OneUptime dati da un altro strumento — callback di CI/CD, avvisi da un altro sistema di monitoraggio, iscrizioni nel tuo CRM.

Per ottenere l'URL, fai clic sul trigger Webhook sulla tela. L'URL si trova in cima alle sue impostazioni, con un pulsante **Copia URL**, i metodi che accetta e un comando `curl` da incollare in un terminale per provarlo:

```bash
curl -X POST "https://oneuptime.example.com/workflow/trigger/<secret key>" \
  -H "Content-Type: application/json" \
  -d '{"message": "Hello"}'
```

L'URL accetta sia `GET` sia `POST`. Chi chiama riceve subito una conferma, `{"status": "Scheduled"}`: il flusso di lavoro vero e proprio viene eseguito in background, quindi chi chiama non vede mai cosa fa. Una chiamata a un flusso di lavoro disattivato o archiviato viene rifiutata con HTTP 400 e il motivo.

Azure Event Grid, Slack, Microsoft Graph e Okta verificano un URL prima di consegnargli qualcosa. L'URL risponde a ogni verifica come si aspetta il suo servizio, come fa [l'URL di un monitor richieste in arrivo](/docs/monitor/incoming-request-monitor#servizi-che-verificano-prima-lurl), e una verifica non avvia alcuna esecuzione. Finché il flusso di lavoro è disattivato o archiviato, una verifica viene rifiutata come una chiamata.

```mermaid title="Cosa succede quando qualcosa chiama l'URL del webhook"
sequenceDiagram
    participant Caller as Il tuo strumento
    participant OneUptime
    participant Runner as Esecutore dei flussi di lavoro
    Caller->>OneUptime: GET o POST all'URL<br/>del webhook
    alt Il flusso di lavoro è attivo
        OneUptime-->>Caller: 200, stato Scheduled
        OneUptime->>Runner: Mette in coda<br/>un'esecuzione con<br/>header, query e corpo
        Runner->>Runner: Esegue i blocchi<br/>dopo il trigger
    else Il flusso di lavoro è<br/>disattivato o archiviato
        OneUptime-->>Caller: 400 con il motivo
    end
```

**Returns**:

| Valore                   | Cosa contiene                                                                                                         |
| ------------------------ | --------------------------------------------------------------------------------------------------------------------- |
| **Intestazioni della richiesta**      | Ogni header della richiesta, con il nome in minuscolo, come `content-type`.                                           |
| **Parametri di query della richiesta** | I parametri della query string dell'URL, per nome.                                                                    |
| **Corpo della Richiesta**         | Il corpo inviato da chi chiama. Un corpo JSON, inviato con `Content-Type: application/json` o un tipo `+json` come i CloudEvents di Azure Event Grid, si può leggere campo per campo, e così anche il JSON inviato come testo semplice, come lo invia Amazon SNS. Qualsiasi altro testo semplice è il testo stesso. |

Leggi un campo aggiungendo il suo nome al riferimento, come in `{{local.components.webhook-1.returnValues.request-body.message}}`.

Una volta arrivata una richiesta, il selettore dei valori di ogni blocco dopo il trigger sa cosa conteneva: elenca i campi del corpo, gli header e i parametri di query, ognuno con il suo contenuto, così puoi scegliere `incident.title` invece di scrivere un percorso. Fino ad allora dice che non è arrivata nessuna richiesta e offre **Copia richiesta di prova**, un comando `curl` per l'URL; i campi compaiono non appena termina l'esecuzione avviata da quella richiesta. Vedi [Usare i valori dei blocchi precedenti](/docs/workflows/authoring#usare-i-valori-dei-blocchi-precedenti).

Per provare il flusso di lavoro senza l'altro strumento, fai clic su **Esegui flusso di lavoro** nel **Costruttore** e inserisci header, parametri di query e un corpo.

### Mantieni privato l'URL

L'ultima parte dell'URL è la chiave segreta del flusso di lavoro, e chiunque abbia l'URL può avviare il flusso di lavoro. Per questo la chiave è nascosta finché non fai clic su **Mostra**, e **Copia URL** copia l'URL completo senza mostrarlo.

Se l'URL trapela, fai clic su **Reimposta URL** nello stesso punto: il flusso di lavoro riceve un nuovo URL e quello vecchio smette subito di funzionare, quindi aggiorna tutto ciò che lo chiama. Solo le persone che possono modificare il flusso di lavoro possono vedere o reimpostare il suo URL — vedi [Sicurezza dei webhook](/docs/workflows/configuration#sicurezza-dei-webhook).

> [!WARNING]
> Tratta l'URL come una password. Chiunque lo abbia può avviare il tuo flusso di lavoro, senza accedere.

## Incoming Email

OneUptime assegna al flusso di lavoro un indirizzo email tutto suo. Ogni email inviata a quell'indirizzo avvia il flusso di lavoro, passandogli l'email: chi l'ha inviata, a chi era destinata, l'oggetto, il testo e l'HTML, gli header e i nomi degli allegati.

Ideale per: agire sulle email di sistemi che non possono chiamare un webhook — avvisi di vecchi strumenti di monitoraggio, comunicazioni di stato di un fornitore, il report che un job notturno invia via email.

Per ottenere l'indirizzo, fai clic sul trigger Email in arrivo sulla tela. L'indirizzo si trova in cima alle sue impostazioni, con un pulsante **Copia indirizzo**. Dallo a ciò che deve avviare il flusso di lavoro: uno strumento che sa solo inviare email, le impostazioni di notifica di un fornitore o una regola di inoltro della tua casella di posta.

Ogni email avvia la propria esecuzione. L'email raggiunge il flusso di lavoro sia che l'indirizzo sia in A o in Cc, sia in copia nascosta, sia che passi per una regola di inoltro. Un'email che nomina l'indirizzo due volte avvia una sola esecuzione.

**Returns**:

| Valore          | Cosa contiene                                                                                           |
| --------------- | ------------------------------------------------------------------------------------------------------- |
| **Da**        | L'indirizzo del mittente.                                                                               |
| **A**          | Tutti i destinatari dell'email, su una riga, come `ops@example.com, oncall@example.com`.                |
| **CC**          | Tutti i destinatari in copia, su una riga.                                                              |
| **Oggetto**     | L'oggetto.                                                                                              |
| **Corpo**        | Il testo semplice dell'email.                                                                           |
| **Corpo HTML**   | L'HTML dell'email, quando ce l'ha. Body e HTML Body vengono tagliati ciascuno a 1 MB.                   |
| **Intestazioni**     | Ogni header dell'email, con il nome in minuscolo, come `message-id`.                                    |
| **Allegati** | Il nome, il tipo e la dimensione di ogni file allegato. I file veri e propri non vengono conservati.    |
| **Ricevuto il** | Quando OneUptime ha ricevuto l'email.                                                                   |

Una volta arrivata un'email, il selettore dei valori di ogni blocco dopo il trigger sa cosa conteneva: elenca ogni header e ogni allegato dell'email, con il loro contenuto, così puoi scegliere `headers.message-id` invece di scrivere un percorso. Fino ad allora dice che all'indirizzo non è ancora arrivata nessuna email. Vedi [Usare i valori dei blocchi precedenti](/docs/workflows/authoring#usare-i-valori-dei-blocchi-precedenti).

Per provare il flusso di lavoro senza inviare un'email, fai clic su **Esegui flusso di lavoro** nella pagina **Costruttore** e compila un mittente, un oggetto e un corpo. I valori che tralasci arrivano vuoti.

Le email avviano il flusso di lavoro solo mentre è attivo. Le email a un flusso di lavoro disattivato vengono ignorate, così come quelle a un flusso di lavoro il cui trigger non è più Email in arrivo.

### Mantieni privato l'indirizzo

La parte dell'indirizzo prima della `@` contiene la chiave segreta del flusso di lavoro, e chiunque abbia l'indirizzo può avviare il flusso di lavoro. Per questo la chiave è nascosta finché non fai clic su **Mostra**, e **Copia indirizzo** copia l'indirizzo completo senza mostrarlo.

Se l'indirizzo trapela, fai clic su **Reimposta indirizzo** nello stesso punto: il flusso di lavoro riceve un nuovo indirizzo, e da quel momento le email al vecchio vengono ignorate, quindi dai il nuovo a tutto ciò che scrive al flusso di lavoro. Solo le persone che possono modificare il flusso di lavoro possono vedere o reimpostare il suo indirizzo — vedi [Sicurezza delle email in arrivo](/docs/workflows/configuration#sicurezza-delle-email-in-arrivo).

> [!WARNING]
> Chiunque può mettere qualsiasi mittente su un'email, quindi **Da** non prova chi l'ha inviata. Verifica qualcosa che conosce solo il vero mittente prima che un passaggio faccia qualcosa di importante.

> [!NOTE]
> In un'installazione self-hosted, OneUptime riceve le email tramite un provider di email in entrata configurato dal tuo amministratore — vedi [Email in entrata con SendGrid](/docs/self-hosted/sendgrid-inbound-email). Fino ad allora il trigger non ha un indirizzo, e le sue impostazioni lo dicono.

## Huntress

OneUptime assegna al flusso di lavoro un URL tutto suo per Huntress, il servizio di rilevamento e risposta gestiti. Huntress vi invia ogni evento su un rapporto di incidente, firmato con il segreto di firma dell'endpoint, e ogni evento avvia il flusso di lavoro una volta: quando il suo SOC invia un rapporto, quando qualcuno lo commenta e quando viene chiuso.

Ideale per: aprire un incidente per ogni rapporto di incidente di Huntress, avvisare la reperibilità e seguire il rapporto fino alla chiusura. Il modello **Open an incident for each Huntress incident report** fa tutte e tre le cose.

Per collegare Huntress, fai clic sul trigger **Report di incidente Huntress** sulla tela: mostra l'URL da dare a Huntress, salva il segreto di firma dell'endpoint e dice quando Huntress ha raggiunto il flusso di lavoro l'ultima volta. Una richiesta non firmata con quel segreto non avvia nulla, quindi l'URL non è una password. Vedi [Huntress](/docs/integrations/huntress) per la configurazione in Huntress, i valori che il trigger restituisce e le sue impostazioni.

## Trigger di eventi OneUptime

Quasi tutto in OneUptime — monitor, incidenti, avvisi, eventi di manutenzione, pagine di stato, policy di reperibilità, team — può avviare un flusso di lavoro. Ognuno offre fino a quattro trigger:

- **On Create** — scatta quando ne viene aggiunto uno nuovo.
- **On Update** — scatta quando uno viene modificato. Salvare un record con i valori che ha già, come un modulo salvato senza modifiche o un interruttore inviato com'è già, non è una modifica e non lo fa scattare.
- **On Create or Update** — scatta in entrambi i casi: una volta quando ne viene aggiunto uno nuovo, e una volta ogni volta che uno viene modificato. Un solo flusso di lavoro tratta allora allo stesso modo un record nuovo e uno modificato, ad esempio per tenere aggiornata una copia in un altro sistema.
- **On Delete** — scatta quando uno viene eliminato.

È così che costruisci «quando in OneUptime succede X, fai Y» senza dover controllare le cose in un ciclo.

**On Update** può essere limitato ad alcuni campi con **Campi da osservare**: allora scatta solo quando un aggiornamento cambia uno di essi, con qualsiasi valore — anche spegnere un interruttore o svuotare un campo conta. **On Create or Update** ha lo stesso **Campi da osservare**, solo per i suoi aggiornamenti: ogni nuovo record lo fa comunque scattare.

```mermaid title="Quando scatta un trigger On Update"
flowchart TB
    save["Un record viene salvato"] --> changed{"È cambiato un valore?"}
    changed -->|"No"| nothing["Non scatta nulla"]
    changed -->|"Sì"| listen{"Fields to watch impostato?"}
    listen -->|"No"| fires["Il flusso di lavoro viene eseguito"]
    listen -->|"Sì"| field{"È cambiato uno dei suoi campi?"}
    field -->|"Sì"| fires
    field -->|"No"| nothing
```

**On Create**, **On Update** e **On Create or Update** passano il record al blocco successivo, con i campi che scegli in **Campi da passare** del trigger. Ad esempio, il trigger **Incident → On Create** passa il nuovo incidente, così il blocco successivo può leggere il suo titolo, la descrizione, la gravità o qualsiasi altro campo selezionato, come `{{local.components.incident-on-create-1.returnValues.model.title}}`. Un campo che non hai selezionato arriva vuoto. Lo stesso vale per un campo in cui il record non ha nulla, come il monitor di un avviso che nessun monitor ha generato.

**On Create or Update** passa anche **Cosa è successo**: `created` quando l'esecuzione è partita da un nuovo record, e `updated` quando è partita da una modifica, come in `{{local.components.incident-on-create-or-update-1.returnValues.what-happened}}`. Per trattare i due casi in modo diverso, confrontalo in un blocco **Se / Altrimenti**, oppure prendi un percorso per ciascuno con **Scegli / Caso**.

Un salvataggio lo fa scattare una volta. Ciò che OneUptime compila mentre crea un record fa parte della creazione, quindi un nuovo record lo fa scattare una volta, come `created`. Le modifiche che OneUptime fa in seguito, come collegare il canale Slack di un incidente, sono aggiornamenti come gli altri: per escluderle, aggiungi a **Campi da osservare** solo i campi che ti interessano.

**On Delete** passa solo l'ID del record eliminato: quando il flusso di lavoro viene eseguito il record non c'è più, quindi i suoi altri campi non si possono leggere.

Per provare un trigger di evento senza aspettare l'evento, fai clic su **Esegui flusso di lavoro** nel **Costruttore** e scegli un record esistente: sono elencati i più recenti, e digitando il numero di un record o parte del suo nome ne trovi un altro. L'esecuzione legge quel record con i campi che hai selezionato, come se l'evento gli fosse appena accaduto; il record in sé non viene modificato né eliminato. Per **On Create or Update**, scegli in **Cosa è successo** se l'esecuzione è per la creazione o per l'aggiornamento del record.

### Gli eventi più usati

| Risorsa                                   | Cosa ci fanno i team                                                                      |
| ----------------------------------------- | ----------------------------------------------------------------------------------------- |
| **Incidente**                             | Reagire quando un incidente viene dichiarato, aggiornato (preso in carico, risolto) o eliminato. |
| **Avviso**                                | Gli stessi tre eventi, per gli avvisi.                                                    |
| **Monitor**                               | Reagire quando un monitor viene aggiunto, modificato o rimosso.                           |
| **Evento di manutenzione**       | Annunciare automaticamente una finestra di manutenzione quando viene pianificata.         |
| **Iscritto alla pagina di stato**              | Dare il benvenuto a chi si iscrive a una pagina di stato.                                 |
| **Policy di reperibilità**                | Sincronizzare le modifiche della policy con un altro sistema di turni.                    |

Nel pannello **Aggiungi trigger** si trovano sotto **Risorse OneUptime**: fai clic sulla risorsa, poi sul trigger. **Sfoglia tutte le risorse** le contiene tutte, e la casella di ricerca trova un trigger da poche parole, come `incident created`.

## Prossimi passi

:::cards
- [Componenti](/docs/workflows/components): Le azioni che aggiungi dopo il trigger.
- [Variabili](/docs/workflows/variables): Leggi nei blocchi successivi ciò che il trigger ha passato.
- [Esecuzioni](/docs/workflows/runs-and-logs): Verifica che il trigger sia scattato e cosa ha portato.
:::
