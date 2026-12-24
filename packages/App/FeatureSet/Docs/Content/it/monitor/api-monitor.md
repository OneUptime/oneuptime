# Monitor API

Un monitor API chiama un endpoint HTTP secondo una pianificazione, con il metodo, le intestazioni e il corpo che scegliete, e controlla cosa torna: il codice di stato, il tempo di risposta, le intestazioni e il corpo. Usatelo per endpoint REST, JSON e GraphQL, controlli di salute e qualsiasi chiamata da cui dipendono i vostri utenti.

> [!TIP]
> Prima volta qui? Inizia dalla guida: [Sapere quando il tuo sito web o la tua API smette di funzionare](/docs/guides/website-down).

:::cards
- [Creare il monitor](#creare-un-monitor-api): Sei passaggi nella dashboard.
- [Opzioni di configurazione](#opzioni-di-configurazione): Metodo, intestazioni, corpo, reindirizzamenti, certificati, timeout e nuovi tentativi.
- [Criteri di monitoraggio](#criteri-di-monitoraggio): Cosa conta come attivo o non disponibile, fin dall'inizio.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Quando fallisce un controllo che dovrebbe riuscire.
:::

## Come funziona

A ogni controllo una sonda invia la richiesta, segue i reindirizzamenti e registra il codice di stato, il tempo di risposta, le intestazioni e il corpo. Una richiesta che fallisce, va in timeout, risponde con uno stato `4xx` o `5xx`, o impiega più di 10 secondi viene ritentata, fino al numero di nuovi tentativi che consentite. Non succede se i criteri del monitor accettano quella risposta così com'è. OneUptime passa poi il risultato attraverso i criteri del monitor.

```mermaid title="Un controllo di un'API"
sequenceDiagram
    participant P as Sonda
    participant A as La vostra API
    participant O as OneUptime
    P->>A: Richiesta con il vostro<br/>metodo, intestazioni e corpo
    A-->>P: Codice di stato,<br/>intestazioni e corpo
    Note over P: Ritenta un errore,<br/>un 4xx o 5xx,<br/>o una risposta<br/>più lenta di 10 s
    P->>O: Risultato del controllo
    O->>O: Controllare i criteri,<br/>dall'alto verso il basso
```

La sonda controlla il certificato dell'API come fa un browser, compreso se il suo emittente lo ha revocato. Un certificato revocato fa fallire il controllo come uno scaduto: il monitor va offline e la causa dell'errore dice che il certificato è stato revocato. **Consenti certificati autofirmati** disattiva questi controlli per il nome host del monitor stesso.

Una sonda che ha perso la propria connessione di rete non riporta alcun risultato, quindi non può segnare la vostra API come offline.

## Prima di iniziare

- **Un ruolo che può creare monitor**: Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore dei monitor o Membro dei monitor, oppure un ruolo personalizzato con il permesso Create Monitor.
- **Una sonda che raggiunga l'API.** Le sonde predefinite del vostro progetto vengono scelte per ogni nuovo monitor. Se un firewall protegge l'API, consentite gli [indirizzi IP delle sonde di OneUptime Cloud](/docs/configuration/ip-addresses). I controlli portano lo `User-Agent` `OneUptime-Probe/<version>`, a meno che il monitor non ne imposti uno proprio, quindi un filtro anti-bot può lasciarli passare in base al nome `OneUptime-Probe`. Qualsiasi client può inviare quel nome, quindi affidati agli indirizzi dove li conosci. Un'API su una rete privata ha bisogno di una [sonda personalizzata](/docs/probe/custom-probe) in quella rete, autorizzata a raggiungere indirizzi privati: vedete [Accesso alla rete privata](/docs/self-hosted/private-network-access).
- **Credenziali come segreti del monitor.** Se l'API richiede una chiave o un token, salvatelo prima come [segreto del monitor](/docs/monitor/monitor-secrets), così il monitor contiene solo un riferimento a esso.

## Creare un monitor API

:::steps
### Iniziare un nuovo monitor

Andate in **Monitor** e fate clic su **Crea monitor**. In **Tipo di monitor**, scegliete **API**.

### Inserire la richiesta

In **URL API**, inserite l'URL completo dell'endpoint, come `https://api.example.com/health`.

### Dargli un nome

Il **Nome** si compila con ciò che avete inserito, ad esempio `api.example.com/health`. Tenetelo o inseritene uno vostro, come `Orders API`, poi fate clic su **Avanti**.

### Testarlo

In **Destinazione del monitor**, scegliete il **Tipo di richiesta API** (**GET** se non lo cambiate). Per aggiungere intestazioni o un corpo, aprite **Altri campi** e compilate **Intestazioni della richiesta** e **Corpo della Richiesta**. Fate clic su **Testa il monitor**: il test parte da una sonda che controlla il monitor. Se volete, sceglietene un'altra in **Seleziona sonda**, poi fate clic su **Esegui test**. **Risultato del test del monitor** mostra cosa ha risposto l'API. Dice anche quale criterio soddisfa la risposta e cosa ne seguirebbe: lo stato, l'incidente o l'avviso, e chi viene avvisato.

### Rivedere i criteri

**Criteri** parte dai [criteri predefiniti](#criteri-predefiniti): offline quando l'API non risponde o risponde con un errore, online con qualsiasi stato `2xx` o `3xx`. Per controllare anche cosa restituisce l'API, aggiungete un filtro, poi fate clic su **Avanti**.

### Scegliere le sonde e creare

Mantenete o cambiate le **Sonde** e l'**Intervallo di monitoraggio** (parte da **Ogni 5 minuti**), poi fate clic su **Crea monitor**. Si apre la pagina del monitor.
:::

## Opzioni di configurazione

### URL API

L'endpoint da chiamare, come URL completo con lo schema, come `https://api.example.com/v1/health`. Potete inserire un [segreto del monitor](/docs/monitor/monitor-secrets) nell'URL come `{{monitorSecrets.NAME}}`. L'errore di un controllo non riuscito indica l'URL solo con schema, host e porta, come `https://api.example.com`, quindi il segreto non viene mai mostrato.

### Segnaposto dinamici nell'URL

Quando un CDN o un proxy di cache sta davanti all'API, una sonda può ricevere la risposta dalla cache anziché dal vostro server. Per aggirare la cache, aggiungete un segnaposto all'URL; la sonda lo sostituisce con un nuovo valore a ogni controllo.

| Segnaposto | Sostituito con | Valore di esempio |
| --- | --- | --- |
| `{{timestamp}}` | L'ora Unix corrente, in secondi | `1719500000` |
| `{{random}}` | Una stringa casuale e univoca di 32 caratteri esadecimali | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

Un URL con un segnaposto:

```text
https://api.example.com/health?cb={{timestamp}}
```

Cosa richiede la sonda in due controlli a cinque minuti di distanza:

```text
https://api.example.com/health?cb=1719500000
https://api.example.com/health?cb=1719500300
```

Usate `{{random}}` allo stesso modo: `https://api.example.com/health?nocache={{random}}`.

### Tipo di richiesta API

Il metodo HTTP da inviare. **GET** è il predefinito; gli altri sono **POST**, **PUT**, **PATCH**, **DELETE** e **HEAD**. Se una richiesta **HEAD** riceve uno stato `4xx` o `5xx`, la sonda la ripete come `GET`. Dopo che un server ha risposto a `HEAD` con `405` o `501`, quel monitor invia subito `GET` per l'ora successiva.

### Altri campi

Queste impostazioni sono ripiegate sotto **Altri campi**. L'intestazione ripiegata le elenca e mostra quali avete cambiato.

| Campo | Predefinito | Cosa fa |
| --- | --- | --- |
| **Intestazioni della richiesta** | Nessuna | Le intestazioni da inviare, come coppie nome e valore. Fate clic su **Aggiungi: Intestazione della richiesta** per ciascuna. |
| **Formato del Corpo della Richiesta** | **JSON** | Come viene letto il corpo. **JSON** accetta qualsiasi valore JSON, come un oggetto, un array, una stringa o un numero. **Testo** accetta tutto il resto, come XML per un endpoint SOAP, testo semplice o campi di un modulo scritti come `a=1&b=2`, e non viene mai letto come JSON. |
| **Corpo della Richiesta** | Nessuno | Il corpo da inviare, di solito con **POST**, **PUT** o **PATCH**. Viene inviato esattamente come lo scrivete: un corpo **JSON** come `application/json`, un corpo **Testo** come `text/plain`, a meno che non impostiate un `Content-Type` in **Intestazioni della richiesta**. Con `application/x-www-form-urlencoded` o `multipart/form-data`, un oggetto **JSON** viene inviato come campi di un modulo. |
| **Non seguire i reindirizzamenti** | Disattivato | Valutare la prima risposta invece di seguire i reindirizzamenti. Vedete [sotto](#non-seguire-i-reindirizzamenti). |
| **Consenti certificati autofirmati** | Disattivato | Saltare la convalida del certificato TLS per il nome host del monitor stesso. |
| **Usa certificato client (mTLS)** | Disattivato | Presentare un certificato client e una chiave privata. Vedete [Certificato client (mTLS)](#certificato-client-mtls). |
| **Timeout della richiesta (secondi)** | `60` | Quanto attendere ogni tentativo. Il massimo è 60 secondi. |
| **Tentativi in caso di errore** | Il predefinito della sonda, di solito `3` | Quante volte ritentare un tentativo fallito. Il massimo è 3. Vedete [Nuovi tentativi e timeout](#nuovi-tentativi-e-timeout). |

Le intestazioni e il corpo della richiesta possono usare [segreti del monitor](/docs/monitor/monitor-secrets), per esempio un'intestazione `Authorization` con il valore `Bearer {{monitorSecrets.ApiKey}}`. In un corpo **JSON**, un segreto tra virgolette, come in `{"password": "{{monitorSecrets.Password}}"}`, viene sottoposto a escape per la sua stringa, così un valore con un `"`, una `\` o un a capo resta una sola stringa. Un segreto fuori dalle virgolette, come in `[{{monitorSecrets.Ids}}]`, viene scritto così com'è, come ogni segreto di un corpo **Testo**.

#### Non seguire i reindirizzamenti

Per impostazione predefinita, la sonda segue i reindirizzamenti (`301`, `302`, `303`, `307` e `308`), fino a 10, e valuta la risposta su cui arriva. Attivate **Non seguire i reindirizzamenti** per valutare invece la risposta di reindirizzamento stessa. I [criteri predefiniti](#criteri-predefiniti) contano una risposta di reindirizzamento come online.

Quando segue un reindirizzamento:

- Un `303`, o un `301` o `302` in risposta a un `POST`, trasforma la richiesta in un `GET` senza corpo, come fanno i browser.
- Le vostre intestazioni della richiesta vanno solo all'origine propria dell'URL (stesso schema, host e porta). Un reindirizzamento verso un'altra origine viene inviato senza di esse.
- Un reindirizzamento verso un'altra origine fa fallire il controllo se la richiesta ha ancora un corpo, o un metodo diverso da `GET` o `HEAD`.
- **Consenti certificati autofirmati** segue i reindirizzamenti che restano sul nome host del monitor stesso. Un reindirizzamento verso un altro nome host viene verificato come di consueto.

#### Certificato client (mTLS)

Se l'API richiede TLS reciproco, attivate **Usa certificato client (mTLS)** e compilate:

| Campo | Cosa inserire |
| --- | --- |
| **Certificato client (PEM)** | Il certificato client codificato in PEM da presentare. |
| **Chiave privata client (PEM)** | La chiave privata corrispondente, codificata in PEM. |
| **Passphrase della chiave privata client** | Facoltativo. La passphrase, solo se la chiave privata è cifrata. |

Equivale alle opzioni `--cert` e `--key` di curl:

```bash
curl --cert client.crt --key client.key https://api.example.com/health
```

Per tenere la chiave fuori dalle impostazioni del monitor, salvate il certificato e la chiave come [segreti del monitor](/docs/monitor/monitor-secrets) e inserite `{{monitorSecrets.NAME}}` in questi campi. I segreti vengono inseriti sul server, e i loro valori non compaiono mai nella dashboard.

Il certificato client viene presentato solo finché la richiesta resta sull'origine dell'URL. Dopo un reindirizzamento verso un'altra origine, la sonda prosegue senza di esso.

#### Nuovi tentativi e timeout

**Tentativi in caso di errore** conta i nuovi tentativi _dopo_ il primo, quindi `0` esegue il controllo una volta e `2` fino a tre volte. Se lasciato vuoto, usa il predefinito della sonda: 3, a meno che `PROBE_MONITOR_RETRY_LIMIT` della sonda non dica altro. La sonda attende un secondo tra un tentativo e l'altro. Un controllo deve stare nel 90% dell'intervallo di monitoraggio: ogni tentativo ha a disposizione l'intero **Timeout della richiesta (secondi)**, o il tempo rimasto quando è minore, e un tentativo fallito viene ripetuto solo se resta il tempo per un altro altrettanto lungo. Un monitor controllato ogni minuto, con il valore predefinito di 60 secondi, riceve un solo tentativo di 54 secondi quando nulla risponde.

Questi errori vengono ritentati: errori di connessione, timeout, risposte `4xx` e `5xx`, e risposte più lente di 10 secondi. Questi no, perché ritentare non li cambia: un URL non valido o bloccato, più di 10 reindirizzamenti e una risposta più grande di 512 KiB. Nemmeno uno stato `4xx` o `5xx` che i vostri criteri contano come online, come il `401` di una pagina dietro un accesso o il `404` di un indirizzo che deve restare inesistente. Una risposta più lenta di 10 secondi viene ritentata solo quando un criterio legge il tempo di risposta.

## Criteri di monitoraggio

I criteri decidono quando l'API conta come online, degradata o offline, e se ciò dichiara un incidente o crea un avviso. Ogni criterio controlla uno o più filtri:

| Filtro | Condizioni | Cosa controlla |
| --- | --- | --- |
| **Online** | **Vero**, **Falso** | Se l'API ha risposto, qualunque sia il codice di stato. |
| **Codice di stato della risposta** | **Uguale a**, **Diverso da**, **Maggiore di**, **Minore di**, **Maggiore o uguale a**, **Minore o uguale a** | Il codice di stato HTTP. |
| **Tempo di risposta (in ms)** | **Maggiore di**, **Minore di**, **Maggiore o uguale a**, **Minore o uguale a** | Quanto è durata la richiesta, reindirizzamenti compresi. |
| **Corpo della Risposta** | **Contiene**, **Non contiene** | Testo nel corpo della risposta. La corrispondenza distingue maiuscole e minuscole. |
| **Intestazione della risposta** | **Contiene**, **Non contiene** | Se la risposta ha un'intestazione con questo nome. Inserite il nome in minuscolo, come `x-request-id`. |
| **Valore dell'intestazione della risposta** | **Contiene**, **Non contiene** | Se un'intestazione ha esattamente questo valore, confrontato in minuscolo, come `application/json`. |
| **Espressione JavaScript** | **Risulta vero** | Un'espressione sulla risposta. Vedete [Espressioni JavaScript](/docs/monitor/javascript-expression). |
| **Timeout della richiesta** | **Vero**, **Falso** | Se la richiesta è andata in timeout a ogni tentativo. |

Una risposta JSON viene controllata nella sua forma compatta, senza spazi tra chiavi e valori. Per trovare `"status": "ok"` con **Corpo della Risposta**, inserite `"status":"ok"`.

**Aggiungi criteri** aggiunge un criterio già chiamato come il suo filtro, per esempio _Response Time (in ms) is above 3000_. Il nome cambia con i filtri finché non ne digitate uno vostro. La descrizione è facoltativa: per aggiungerne una, aprite le **Impostazioni** del criterio.

Con due o più filtri, **Condizione di corrispondenza** decide se devono corrispondere **Tutti** o basta **Qualsiasi** filtro. Le **Azioni** di un criterio decidono cosa fa: cambiare lo stato del monitor, creare un avviso, dichiarare un incidente, o più di queste cose.

### Criteri predefiniti

Un nuovo monitor API parte con due criteri, quindi funziona senza cambiare nulla:

- **Offline** — l'API non risponde, o risponde con un codice di stato pari o superiore a `400` (o inferiore a `200`). Il monitor viene segnato **Offline** e viene creato un incidente. L'incidente si risolve da solo quando l'API torna disponibile.
- **Online** — l'API risponde con qualsiasi codice di stato `2xx` o `3xx`, come `200`, `201`, `202` o `204`. Il monitor viene segnato **Operativo**.

Nell'elenco dei criteri prendono il nome dal monitor: «Verifica se _nome del monitor_ è offline» e «Verifica se _nome del monitor_ è online».

Quindi un endpoint che risponde `201 Created` o `204 No Content` conta come attivo. Se per voi solo un codice di stato significa che tutto è a posto, modificate entrambi i criteri nella pagina **Configurazione → Criteri** del monitor: per esempio **Codice di stato della risposta** / **Uguale a** / `200` nel criterio online e **Diverso da** / `200` in quello offline, al posto dei due filtri sul codice di stato che ha ciascuno. Per controllare anche cosa restituisce l'API, aggiungete un filtro **Corpo della Risposta** o **Espressione JavaScript** al criterio offline.

I criteri vengono controllati dall'alto verso il basso, e il primo che corrisponde decide cosa succede.

Quando nessuno corrisponde, il monitor torna al suo stato predefinito: **Operativo**, a meno che non ne scegliate un altro sotto **Altri campi**, sotto i criteri. L'intestazione ripiegata di **Altri campi** mostra di quale stato si tratta.

I monitor creati prima che OneUptime cambiasse queste impostazioni predefinite mantengono i criteri con cui sono stati creati, che contano solo `200` come online. I monitor creati tramite l'API o Terraform usano i criteri che inviate.

### Valutare su un periodo di tempo

**Valuta questo criterio su un periodo di tempo** è una casella sotto un filtro, offerta per **Online**, **Codice di stato della risposta**, **Tempo di risposta (in ms)**, **Corpo della Risposta**, **Intestazione della risposta**, **Valore dell'intestazione della risposta**, **Espressione JavaScript** e **Timeout della richiesta**. Attivatela per valutare una finestra di controlli passati invece dell'ultimo: scegliete un'aggregazione in **Valuta** e una finestra, da 2 minuti a 24 ore, in **Nell'ultimo periodo di**.

| Aggregazione | Corrisponde quando |
| --- | --- |
| **Media**, **Somma**, **Valore massimo**, **Valore minimo**, **Percentile** | Quel valore, sulla finestra, soddisfa la condizione, come il tempo di risposta p95. Solo filtri numerici. |
| **Tutti i valori** | Ogni controllo nella finestra soddisfa la condizione. |
| **Qualsiasi valore** | Almeno un controllo nella finestra soddisfa la condizione. |
| **Conteggio**, **Percentuale**, **Cambi di stato** | Quanti controlli hanno soddisfatto la condizione, la loro quota o quante volte sono passati dal soddisfarla al non soddisfarla viene confrontato con il numero impostato sotto. |
| **Controllo precedente** | Questo controllo, confrontato con il controllo precedente della sonda come impostato in **Variazione rispetto al controllo precedente**: un tempo di risposta superiore di oltre il 50%, per esempio. Un filtro vero o falso corrisponde al controllo che ha iniziato a soddisfare la condizione. |

L'opzione **Tutti i valori** corrisponde solo quando la finestra è davvero coperta da dati. Un monitor appena creato, o uno i cui controlli hanno smesso di essere registrati, non ha abbastanza storico per dire qualcosa sugli ultimi N minuti, quindi il criterio attende invece di corrispondere sull'unica lettura che ha. **Qualsiasi valore** è l'impostazione per «avvisami appena un singolo controllo supera la soglia» e scatta comunque subito.

Un corpo, un'intestazione, un valore di intestazione o un'espressione non è un numero che OneUptime registra, quindi per questi filtri e per **Timeout della richiesta** registra se il filtro ha corrisposto a ogni controllo, e valuta la finestra da quella registrazione con **Tutti i valori** o **Qualsiasi valore**. Può anche contarla con **Conteggio**, **Percentuale** o **Cambi di stato**. È così che un monitor supera un riavvio. Un'app che si sta avviando può rispondere `200` con una pagina segnaposto come `Application starting...`; con **Tutti i valori**, un filtro **Corpo della Risposta** che cerca il titolo dell'app porta il monitor offline solo quando la pagina segnaposto è durata per tutta la finestra. Con **Controllo precedente**, il filtro corrisponde al controllo in cui ha iniziato a corrispondere.

Scegliete una finestra più lunga dell'intervallo di monitoraggio, così che contenga più controlli: un monitor controllato ogni 5 minuti ha un solo controllo in qualsiasi finestra di 5 minuti.

**Se nessun dato** decide cosa succede finché la finestra non può sostenere il criterio:

| Opzione | Cosa succede | Da usare per |
| --- | --- | --- |
| **Ignore** (predefinito) | Il criterio non corrisponde. | Avvisi a soglia ordinari. |
| **Trigger** | I dati mancanti contano come il problema. | Controlli in cui il silenzio è di per sé un guasto. |
| **Treat As Zero** | La finestra viene confrontata come un singolo zero. | Contatori in cui nessun evento significa davvero zero. |

### Esempi di criteri

| Obiettivo | Filtro | Condizione | Valore |
| --- | --- | --- | --- |
| Segnare l'API degradata quando è lenta | **Tempo di risposta (in ms)** | **Maggiore di** | `1000` |
| Offline quando il controllo di salute segnala un problema | **Corpo della Risposta** | **Non contiene** | `"status":"ok"` |
| Lo stesso, letto dal JSON analizzato | **Espressione JavaScript** | **Risulta vero** | `"{{responseBody.status}}" !== "ok"` |
| Accettare solo `201` da un `POST` | **Codice di stato della risposta** | **Uguale a** | `201` |

Per superare un riavvio, attivate **Valuta questo criterio su un periodo di tempo** per il filtro del corpo della risposta e scegliete **Tutti i valori** su 15 minuti.

## Risoluzione dei problemi

:::details L'API risponde alle mie richieste, ma il monitor è offline
La sonda ha ricevuto una risposta diversa dalla vostra. La causa principale dell'incidente, e **Log di monitoraggio** sul monitor, mostrano cosa ha visto la sonda. Controllate che la sonda invii ciò che l'API si aspetta: il metodo, l'intestazione `Authorization`, il corpo. Anche un firewall o un limitatore di frequenza davanti all'API può bloccare le sonde: consentite gli [indirizzi IP delle sonde di OneUptime Cloud](/docs/configuration/ip-addresses). Un filtro anti-bot può lasciar passare i controlli anche in base allo `User-Agent` che portano, `OneUptime-Probe/<version>`.
:::

:::details Il monitor invia `{{monitorSecrets.NAME}}` alla lettera
Il monitor non può usare il segreto, oppure il nome non corrisponde. Vedete [Segreti del monitor](/docs/monitor/monitor-secrets) per sapere chi può usare un segreto.
:::

:::details Il controllo fallisce con «unsafe cross-origin redirect»
L'API ha reindirizzato una richiesta con un corpo, o con un metodo diverso da `GET` o `HEAD`, verso un'altra origine, e la sonda non inoltra richieste del genere. Puntate il monitor sull'URL verso cui l'API reindirizza, oppure attivate **Non seguire i reindirizzamenti** e controllate il reindirizzamento stesso.
:::

:::details Il controllo fallisce con «Remote response exceeded the allowed size.»
La sonda legge al massimo 512 KiB di una risposta, e questa è più grande. Chiamate un endpoint che restituisce meno, per esempio con una dimensione di pagina più piccola.
:::

:::details Il controllo fallisce con «Il corpo della richiesta non è un JSON valido, quindi la richiesta non è stata inviata.»
Il corpo non è JSON una volta inseriti i suoi [segreti del monitor](/docs/monitor/monitor-secrets), quindi la sonda non ha inviato la richiesta. Correggete il corpo in **Altri campi**, o il valore di un segreto fuori dalle virgolette, che viene scritto così com'è. Per inviare un corpo che non è JSON, come XML o campi di un modulo, impostate **Formato del Corpo della Richiesta** su **Testo**.
:::

:::details Il controllo dice che la sonda è troppo vecchia per inviare il corpo della richiesta
Il corpo del monitor è un array JSON, un singolo valore o **Testo**, e la sonda personalizzata che lo controlla esegue una versione più vecchia, che invia solo un oggetto JSON, quindi il controllo non è stato eseguito su di essa. Il modulo del monitor e la pagina della sonda indicano una sonda del genere. [Aggiornate la sonda](/docs/probe/custom-probe#aggiornare-una-sonda) all'ultima versione oppure controllate il monitor da un'altra sonda.
:::

## Passaggi successivi

:::cards
- [Espressioni JavaScript](/docs/monitor/javascript-expression): Controllare campi in profondità in una risposta JSON.
- [Segreti del monitor](/docs/monitor/monitor-secrets): Tenere chiavi API e token fuori dalle impostazioni del monitor.
- [Monitor sito web](/docs/monitor/website-monitor): Controllare una pagina web invece di un endpoint.
- [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating): Inserire dettagli della risposta nei titoli di incidenti e avvisi.
:::
