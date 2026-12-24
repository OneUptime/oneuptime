# Monitor richieste in arrivo

Un monitor di richieste in arrivo vi dà un URL a cui altri sistemi inviano richieste HTTP. OneUptime valuta ogni richiesta in base ai vostri criteri e può cambiare lo stato del monitor, dichiarare incidenti e avvisare chi è di turno.

Copre due compiti diversi:

- **Monitoraggio con heartbeat** — un cron job, un worker o un dispositivo chiama l'URL a intervalli regolari, e OneUptime apre un incidente quando le chiamate smettono di arrivare.
- **Ricevere avvisi da un altro sistema** — Prometheus Alertmanager, Grafana o qualsiasi cosa sappia inviare JSON in POST vi invia i propri avvisi, e OneUptime trasforma ciascuno in un incidente con escalation della reperibilità e risoluzione automatica al ripristino.

Entrambi usano lo stesso tipo di monitor. A distinguerli sono i criteri che configurate.

:::cards
- [Creare il monitor](#creare-un-monitor-di-richieste-in-arrivo): Ottenete un URL di heartbeat in pochi passaggi.
- [Inviare un heartbeat](#inviare-un-heartbeat): Da curl, cron, Node.js, Python o Go.
- [Avvisare quando le chiamate si fermano](#segnare-offline-se-non-arriva-un-heartbeat-in-10-minuti-un-interruttore-a-uomo-morto): Trasformate il monitor in un interruttore a uomo morto.
- [Ricevere avvisi](#ricevere-avvisi-da-un-altro-sistema): Un incidente per ogni avviso di Alertmanager o Grafana.
- [Pubblicare su Slack senza chiamare nessuno](#pubblicare-su-slack-senza-chiamare-nessuno): Notificare un canale e chiamare chi è di turno solo fuori orario.
- [Sottoscrivere SNS o Event Grid](#sottoscrivere-amazon-sns-o-azure-event-grid): Confermate la sottoscrizione con un clic.
:::

## Come funziona

Niente controlla il vostro sistema dall'esterno: il vostro sistema chiama l'URL del monitor, OneUptime risponde subito e poi valuta la richiesta in base ai criteri del monitor. Un criterio che cerca richieste che hanno *smesso* di arrivare viene anche ricontrollato in background ogni 30 secondi, così anche il silenzio può aprire un incidente.

```mermaid title="Un heartbeat, dal vostro job a chi è di turno"
sequenceDiagram
    participant J as Il vostro job
    participant O as OneUptime
    participant T as Team di reperibilità
    J->>O: GET o POST /heartbeat/KEY
    O-->>J: 200 subito
    O->>O: Valutare i criteri
    Note over O: Ogni 30 secondi, cercare<br/>le richieste mancanti
    O->>T: Incidente, se un<br/>criterio corrisponde
```

Usatelo per:

- Monitorare cron job e attività pianificate
- Verificare che i worker in background siano in esecuzione
- Monitorare servizi dietro firewall, irraggiungibili dall'esterno
- Ricevere avvisi da Prometheus Alertmanager, Grafana e altri sistemi di avviso
- Seguire i segnali di heartbeat di qualsiasi sistema in grado di usare HTTP

## Creare un monitor di richieste in arrivo

:::steps
### Iniziare un nuovo monitor

Andate in **Monitor** e fate clic su **Crea monitor**.

### Scegliere Richiesta in arrivo

In **Tipo di monitor**, scegliete **Richiesta in arrivo**: è uno dei tipi comuni in alto. Inserite un **Nome**, poi fate clic su **Avanti**.

### Rivedere i criteri

Il passaggio **Criteri** parte con [i criteri predefiniti](#cosa-ottenete-subito). Per un heartbeat, fate clic su **Aggiungi criteri** e date al nuovo criterio un filtro **Richiesta in arrivo** / **Non ricevuto in minuti** che porti lo stato a offline e dichiari un incidente, con **Risoluzione automatica dell'incidente** attiva. Poi trascinatelo in cima all'elenco: vedete [Criteri di esempio](#criteri-di-esempio) per capire perché.

### Creare il monitor

Fate clic su **Crea monitor**. Il monitor si apre sulla sua pagina **Panoramica**, dove la scheda **Send the first heartbeat** mostra l'**Heartbeat URL** con un pulsante di copia e un comando `curl` di esempio.

### Inviare la prima richiesta

Configurate il vostro servizio perché invii richieste a quell'URL (vedete [Inviare un heartbeat](#inviare-un-heartbeat)). Quando arriva la prima richiesta, la scheda lascia il posto alla cronologia del monitor, e una scheda **Heartbeat URL** mostra l'URL e quando è arrivata l'ultima richiesta.
:::

> [!NOTE]
> L'URL contiene la chiave segreta del monitor, quindi possono vederlo solo le persone che possono modificare i monitor. Potete ritrovarlo in qualsiasi momento nella pagina **Documentazione** del monitor, nella sezione **Configurazione** del suo menu laterale.

## L'URL della richiesta

Il vostro monitor ha un URL univoco in questo formato:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

Sostituite `https://oneuptime.com` con l'URL della vostra istanza di OneUptime se è self-hosted.

Inviate richieste **GET** o **POST** a questo URL. HEAD viene accettato e trattato come GET; PUT, PATCH e DELETE restituiscono 404. La chiave segreta nel percorso è la credenziale: non serve alcuna intestazione né token, a meno che il progetto non [richieda un segreto a ogni richiesta](#richiedere-un-segreto-a-ogni-richiesta). Le query string vengono ignorate: inviate ciò che i criteri devono leggere nel corpo o nelle intestazioni.

> [!WARNING]
> Chiunque conosca questo URL può segnare il monitor come sano, quindi trattatelo come un segreto. Se trapela, aprite la pagina **Impostazioni** del monitor e fate clic su **Reimposta la chiave segreta della richiesta in arrivo**, poi aggiornate ogni mittente. La panoramica del monitor mostra l'ultima richiesta così come la conservano i suoi log: con segreti e dati personali mascherati, e senza intestazioni né corpo quando **Conserva il contenuto della richiesta** è disattivato. Il mascheramento riconosce i nomi e i modelli che conosce, quindi non inviate chiavi API o token verso questo endpoint.

> [!IMPORTANT]
> OneUptime risponde subito `200` con un oggetto JSON vuoto (`{}`) ed elabora la richiesta in una coda. Quella risposta viene scritta prima di qualsiasi convalida, quindi un `200` **non** conferma che la richiesta sia stata accettata: anche una chiave segreta sbagliata, un monitor eliminato e un monitor disattivato restituiscono `200`. Controllate la cronologia del monitor per confermare che le richieste arrivino. Un progetto che richiede un segreto a ogni richiesta risponde `401` a una richiesta senza segreto, e un servizio che verifica l'URL prima di consegnare qualcosa riceve la risposta che si aspetta: vedete [Servizi che verificano prima l'URL](#servizi-che-verificano-prima-lurl).

### Inviare un corpo della richiesta

Se volete raggiungere campi all'interno del corpo (`{{requestBody.status}}` in un titolo di incidente, un percorso JSON nel raggruppamento degli incidenti o un criterio con espressione JavaScript), inviate `Content-Type: application/json`. È il formato che questa documentazione presuppone ovunque. Il corpo deve essere un oggetto o un array JSON: un JSON malformato, o un valore isolato come `"error"`, viene rifiutato con un `500`.

| Tipo di contenuto | Cosa vedono criteri e modelli |
| --- | --- |
| `application/json` | Il JSON analizzato. |
| `application/x-www-form-urlencoded` | Il modulo analizzato. Le chiavi tra parentesi quadre si annidano (`alerts[0][status]=firing`), e ogni valore è una stringa. |
| `text/plain` | Il JSON analizzato, quando il testo è un oggetto o un array JSON: è così che Amazon SNS invia i suoi messaggi. Qualsiasi altro testo è il testo stesso, quindi `backup failed: error 42` porta il monitor offline con i criteri predefiniti. |
| `application/cloudevents+json`, o un altro tipo `+json` | Il JSON analizzato: è così che Azure Event Grid consegna i CloudEvents. |
| Qualsiasi altro, o nessuno | Un corpo vuoto (`{}`), quindi nessun riferimento a `requestBody` si risolve, e un modello lo lascia così com'è. |

Sono accettati corpi fino a 50 MB; uno più grande viene rifiutato con un `413`. I corpi compressi con `Content-Encoding: gzip` vengono decompressi (fino a 50 MB) e letti in base al loro tipo di contenuto, esattamente come i corpi non compressi.

### Inviare un heartbeat

Ogni esempio invia una richiesta. Sostituite `YOUR_SECRET_KEY` con la chiave presa dall'URL del vostro monitor.

:::tabs
@tab curl
```bash
# Simple GET request
curl https://oneuptime.com/heartbeat/YOUR_SECRET_KEY

# POST request with a JSON body
curl -X POST https://oneuptime.com/heartbeat/YOUR_SECRET_KEY \
  -H "Content-Type: application/json" \
  -d '{"status": "healthy", "version": "1.2.3"}'
```
@tab Cron
```bash
# Send a heartbeat every 5 minutes
*/5 * * * * curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY > /dev/null

# Or ping only when the job succeeds, so a failed run counts as a missed heartbeat
0 2 * * * /usr/local/bin/backup.sh && curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY > /dev/null
```
@tab Node.js
```javascript title="heartbeat.mjs"
// Node.js 18 or later: fetch is built in. Run with `node heartbeat.mjs`.
const response = await fetch(
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY",
  {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ status: "healthy", version: "1.2.3" }),
  },
);

console.log(response.status); // 200
```
@tab Python
```python title="heartbeat.py"
# Python 3, standard library only. Run with `python3 heartbeat.py`.
import json
import urllib.request

request = urllib.request.Request(
    "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY",
    data=json.dumps({"status": "healthy", "version": "1.2.3"}).encode(),
    headers={"Content-Type": "application/json"},
    method="POST",
)

with urllib.request.urlopen(request, timeout=10) as response:
    print(response.status)  # 200
```
@tab Go
```go title="heartbeat.go"
// Run with `go run heartbeat.go`.
package main

import (
	"bytes"
	"fmt"
	"net/http"
)

func main() {
	body := []byte(`{"status": "healthy", "version": "1.2.3"}`)

	resp, err := http.Post(
		"https://oneuptime.com/heartbeat/YOUR_SECRET_KEY",
		"application/json",
		bytes.NewReader(body),
	)
	if err != nil {
		panic(err)
	}
	defer resp.Body.Close()

	fmt.Println(resp.StatusCode) // 200
}
```
@tab PowerShell
```powershell
# Windows PowerShell 5.1 or PowerShell 7
Invoke-RestMethod -Method Post `
  -Uri "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY" `
  -ContentType "application/json" `
  -Body '{"status": "healthy", "version": "1.2.3"}'
```
:::

## Richiedere un segreto a ogni richiesta

Chiunque abbia l'URL di un monitor può inviargli richieste. Un Proprietario del progetto o un Amministratore del progetto può far richiedere in più a ogni monitor di richieste in arrivo del progetto uno dei segreti propri del progetto, chiunque abbia configurato il monitor: attivate **Richiedi un segreto a ogni richiesta**. Una richiesta senza segreto viene rifiutata con `401` e il motivo, prima di contare come heartbeat, di essere conservata come ultima richiesta del monitor o di raggiungere qualsiasi criterio. Una richiesta con un segreto prosegue verso i criteri propri del monitor, come prima.

I Proprietari del progetto e gli Amministratori del progetto gestiscono i segreti e l'interruttore, e così un ruolo personalizzato con i permessi Create, Read, Edit e Delete Incoming Request Secret: Read mostra i valori dei segreti, ed Edit attiva e disattiva anche l'interruttore.

:::steps
### Create un segreto

Andate in **Monitor → Impostazioni → Segreti webhook in arrivo** e create un segreto. Dategli un nome e OneUptime genera il valore; copiatelo dall'elenco.

### Inviatelo da ogni mittente

Inviate il segreto nell'intestazione `X-OneUptime-Secret`, o come token Bearer nell'intestazione `Authorization`, secondo ciò che il vostro mittente sa impostare. Un mittente che non può impostare un'intestazione propria può invece firmare ogni richiesta con il segreto: vedete [Firmare le richieste con il segreto](#firmare-le-richieste-con-il-segreto).

### Trovate i mittenti dimenticati

Non appena il progetto ha un segreto, OneUptime controlla ogni richiesta, senza ancora rifiutarne nessuna. **Richieste senza segreto**, nella stessa pagina, elenca ogni monitor di richieste in arrivo che ha ricevuto una richiesta senza un segreto valido nelle ultime 24 ore, e perché: non ne è stato inviato nessuno, o ne è stato inviato uno errato. Correggete quei mittenti. Un monitor i cui mittenti sono stati corretti mostra in **Ultima con segreto** un orario successivo a quello in **Ultima senza segreto**, ed esce dall'elenco entro 24 ore.

### Attivate il requisito

Attivate **Richiedi un segreto a ogni richiesta**. Non si può attivare finché il progetto non ha alcun segreto, così nessun mittente viene rifiutato per errore. Prima di attivarsi, indica quanti monitor di richieste in arrivo hanno ricevuto una richiesta senza un segreto valido nelle ultime 24 ore, se ce ne sono: i loro mittenti vengono rifiutati da quel momento.
:::

```bash
curl -X POST https://oneuptime.com/heartbeat/YOUR_SECRET_KEY \
  -H "X-OneUptime-Secret: YOUR_PROJECT_SECRET"

# Or as a bearer token
curl -X POST https://oneuptime.com/heartbeat/YOUR_SECRET_KEY \
  -H "Authorization: Bearer YOUR_PROJECT_SECRET"
```

OneUptime non conserva mai il segreto: toglie l'intestazione dalla richiesta e maschera un token Bearer che sia uno dei segreti del progetto prima di conservare qualsiasi cosa.

Un indirizzo che invia a un monitor più di 10 segreti errati diversi in 15 minuti viene poi rifiutato con `429` per qualsiasi segreto invii, giusto o sbagliato, fino all'ora indicata dalla sua intestazione `Retry-After`, al massimo 15 minuti. I mittenti ad altri indirizzi non ne risentono, e un mittente che continua a inviare un vecchio segreto continua a ricevere il `401` che dice cosa non va.

> [!TIP]
> Per sostituire un segreto senza rifiutare nessuno, createne un secondo, spostate i vostri mittenti su di esso, poi eliminate quello vecchio quando il suo **Ultimo utilizzo** smette di cambiare. Qualsiasi segreto del progetto viene accettato, a meno che non sia limitato ad altri monitor, e l'ultimo che copre un monitor non si può eliminare finché il requisito è attivo.

### Firmare le richieste con il segreto

Un mittente può firmare ogni richiesta con il segreto invece di inviarlo, il che è più sicuro: non viaggia nulla di segreto, e una richiesta intercettata non può essere inviata di nuovo più tardi. Preferitelo ovunque un mittente sappia firmare. OneUptime controlla queste firme, ognuna un HMAC-SHA256 in esadecimale con il segreto come chiave:

| Mittente | Intestazione | Cosa viene firmato |
| --- | --- | --- |
| Il vostro codice | `X-OneUptime-Signature: t=<time>,v1=<signature>` | `<time>.<body>` |
| Webhook di GitHub | `X-Hub-Signature-256` | Il corpo |
| Slack | `X-Slack-Signature`, con `X-Slack-Request-Timestamp` | `v0:<time>:<body>` |
| Stripe | `Stripe-Signature` | `<time>.<body>` |

`<time>` è il momento in cui la richiesta è stata firmata, in secondi dal 1970. Una firma a più di 5 minuti dall'orologio di OneUptime viene rifiutata, e così una richiesta firmata inviata una seconda volta; la firma di GitHub non contiene un'ora, quindi OneUptime ricorda ognuna per un giorno. Per GitHub, date al webhook uno dei segreti del progetto come segreto. Slack e Stripe creano un proprio segreto di firma: create il segreto del progetto con quel valore, in **Altri campi**.

```bash
body='{"status":"healthy"}'
t=$(date +%s)
sig=$(printf '%s.%s' "$t" "$body" | openssl dgst -sha256 -hmac "YOUR_PROJECT_SECRET" | sed 's/^.* //')

curl -X POST https://oneuptime.com/heartbeat/YOUR_SECRET_KEY \
  -H "Content-Type: application/json" \
  -H "X-OneUptime-Signature: t=$t,v1=$sig" \
  -d "$body"
```

Un segreto nella query string dell'URL non viene accettato: proxy e log di accesso conservano gli URL interi, accanto alla chiave propria del monitor. L'ingress richieste in arrivo di una sonda inoltra il corpo di una richiesta firmata così come è arrivato, quindi la sua firma vale anche passando da lì.

### Limitare un segreto ad alcuni monitor

Un segreto viene accettato da ogni monitor di richieste in arrivo del progetto a meno che non lo limitiate, come fa un progetto i cui tenant inviano ciascuno il proprio segreto: in **Altri campi**, scegliete **Monitor specifici** o **Monitor con etichette**. Ogni altro monitor lo rifiuta con `401`, come rifiuta un segreto errato, e **Richieste senza segreto** ne indica il motivo come **Segreto non valido per questo monitor**. Finché il requisito è attivo, il progetto mantiene almeno un segreto che copre un monitor.

## Criteri di monitoraggio

Potete configurare criteri per stabilire quando il vostro servizio è considerato online, degradato oppure offline. Ogni filtro di un criterio ha un **Tipo di filtro** (cosa guardare), una **Condizione del filtro** (come confrontare) e un **Valore**.

### Cosa ottenete subito

Un nuovo monitor di richieste in arrivo viene creato con due criteri che leggono il corpo della richiesta:

| Criterio | Tipo di filtro | Condizione del filtro | Valore | Effetto |
| -------- | ------------ | ---------------- | ------- | -------------------------------------------- |
| Offline  | Corpo della Richiesta | Contiene | `error` | Segna il monitor offline, apre un incidente |
| Online   | Corpo della Richiesta | Non contiene | `error` | Segna il monitor online |

È adatto al caso comune in cui il mittente riporta il proprio stato nel payload: una richiesta il cui corpo menziona `error` porta il monitor offline, e la richiesta successiva senza quella parola lo riporta online e risolve l'incidente. Una richiesta senza alcun corpo conta come «non contiene `error`», quindi una semplice chiamata di heartbeat mantiene il monitor online.

Sostituite il valore con ciò che il vostro mittente emette davvero (`"status":"firing"`, `FAILED` e così via): la corrispondenza è una ricerca di sottostringa sensibile a maiuscole e minuscole su tutto il corpo, chiavi comprese, quindi anche `{"error":null}` corrisponde a `error`.

> [!NOTE]
> Questi criteri predefiniti **non** sono un interruttore a uomo morto: niente qui scatta quando le richieste smettono di arrivare. Se volete essere avvisati del silenzio, aggiungete un criterio **Richiesta in arrivo** / **Non ricevuto in minuti** come descritto più sotto.

### Tipi di filtro disponibili

| Tipo di filtro | Controlla | Note |
| --------------------- | ------------------------------------------------------ | -------------------------------------------------------------------------------------------- |
| Richiesta in arrivo | Se è stata ricevuta una richiesta in una finestra di tempo | L'unico controllo che può scattare quando non arriva nulla |
| Corpo della Richiesta | Il corpo della richiesta | Corrispondenza di sottostringa. I corpi oggetto vengono confrontati come JSON compatto |
| Intestazione della richiesta | I nomi delle intestazioni della richiesta | Corrispondenza esatta con un nome di intestazione intero, senza distinguere maiuscole e minuscole |
| Valore dell'intestazione della richiesta | I valori delle intestazioni della richiesta | Corrispondenza esatta con un valore di intestazione intero, senza distinguere maiuscole e minuscole |
| Espressione JavaScript | Qualsiasi espressione su `requestBody` e `requestHeaders` | L'opzione più flessibile: vedete [Espressioni JavaScript](/docs/monitor/javascript-expression) |

### Condizioni del filtro

Ogni tipo di filtro offre le proprie condizioni:

| Tipo di filtro | Condizioni |
| --- | --- |
| **Richiesta in arrivo** | **Ricevuto in minuti**: è stata ricevuta una richiesta entro il numero di minuti indicato. **Non ricevuto in minuti**: non è stata ricevuta alcuna richiesta entro il numero di minuti indicato. |
| **Corpo della Richiesta**, **Intestazione della richiesta**, **Valore dell'intestazione della richiesta** | **Contiene** e **Non contiene** |
| **Espressione JavaScript** | **Risulta vero** |

> [!NOTE]
> Nomi e valori delle intestazioni vengono confrontati in minuscolo, con il nome o il valore intero, non con una sottostringa: `application/json` non corrisponde a `application/json; charset=utf-8`. Solo **Corpo della Richiesta** cerca sottostringhe. Vengono salvate anche le intestazioni aggiunte dal vostro proxy o dal bilanciatore di carico di OneUptime (`x-forwarded-for`, `x-real-ip`).

I corpi oggetto vengono confrontati come JSON compatto senza spazi, quindi un filtro **Corpo della Richiesta** / **Contiene** va scritto `"status":"firing"`: copiare `"status": "firing"` da un payload formattato non corrisponderà mai.

### Criteri di esempio

#### Segnare offline se non arriva un heartbeat in 10 minuti (un interruttore a uomo morto)

| Campo | Valore |
| --- | --- |
| **Tipo di filtro** | Richiesta in arrivo |
| **Condizione del filtro** | Non ricevuto in minuti |
| **Valore** | `10` |

#### Segnare degradato in base al contenuto del corpo della richiesta

| Campo | Valore |
| --- | --- |
| **Tipo di filtro** | Corpo della Richiesta |
| **Condizione del filtro** | Contiene |
| **Valore** | `"status":"degraded"` |

> [!IMPORTANT]
> Mettete l'interruttore a uomo morto **sopra** i criteri predefiniti. I criteri vengono controllati dall'alto, e decide il primo che corrisponde. Il controllo in background rilegge l'ultima richiesta, quindi il criterio online predefinito ("Corpo della Richiesta Non contiene `error`") continua a corrispondervi, e un criterio sotto di esso non arriva mai al suo turno. **Aggiungi criteri** aggiunge un criterio in fondo: trascinatelo in alto.

> [!WARNING]
> Un monitor viene rivalutato in background solo se almeno uno dei suoi criteri controlla **Richiesta in arrivo**. Un monitor i cui criteri controllano solo il corpo della richiesta, Intestazione della richiesta o un'espressione JavaScript viene valutato quando arriva una richiesta e in nessun altro momento, quindi non può mai andare offline da solo. Se volete un allarme per heartbeat mancante, vi serve un criterio **Richiesta in arrivo**.

Il controllo in background conta minuti interi e scatta quando è passato *più* del valore: "Non ricevuto in minuti: 10" scatta circa 11 minuti dopo l'ultima richiesta (il controllo gira ogni 30 secondi). Un monitor che non ha mai ricevuto una richiesta viene trattato come se la sua ora di creazione fosse l'ultima richiesta, quindi lo stesso criterio su un monitor appena creato scatta circa 11 minuti dopo la creazione, anche se il mittente non è mai stato collegato. Contano solo i minuti in cui OneUptime stava ricevendo: i minuti in cui OneUptime stesso si riavvia, viene aggiornato o recupera il ritardo non contano, come spiega [Quando OneUptime non riceve dati](/docs/monitor/when-oneuptime-is-not-receiving).

## Ricevere avvisi da un altro sistema

Alertmanager, Grafana e strumenti simili inviano in POST un documento JSON che descrive uno o più avvisi. Per impostazione predefinita un criterio apre **un** incidente, quindi un payload con cinque avvisi produrrebbe un solo incidente. Il raggruppamento degli incidenti cambia le cose: estrae un valore dal payload e apre un **incidente separato per ogni valore distinto**, e possono essere tutti aperti contemporaneamente.

```mermaid title="Raggruppamento degli incidenti: un incidente per avviso nel payload"
flowchart TB
    payload["Payload del webhook"] --> keys["Una chiave per avviso"]
    keys --> state{"Avviso risolto?"}
    state -->|No| open["Aprire o mantenere il suo incidente"]
    state -->|Sì| resolve["Risolvere il suo incidente"]
```

### Attivare il raggruppamento degli incidenti

:::steps
1. Aprite il criterio ed espandete **Impostazioni**.
2. Attivate **Raggruppa incidenti e avvisi per un campo del payload**.
3. Compilate **Apri un incidente separato per ogni…**. Perché ogni incidente si risolva da solo, compilate anche il campo e il valore sotto **Risolvi automaticamente ogni incidente quando…** (più sotto). Poi salvate il monitor.
:::

| Campo | Esempio | Cosa fa |
| ---------------------------------- | ---------------------------------------- | ---------------------------------------------------------------------- |
| Apri un incidente separato per ogni… | `requestBody.alerts[*].labels.alertname` | Il percorso i cui valori distinti separano gli incidenti |
| Campo che segnala il ripristino | `requestBody.alerts[*].status` | Il percorso controllato per decidere che un avviso si è ripristinato |
| Valore che indica il ripristino | `resolved` | Il valore esatto che segnala il ripristino |
| Numero massimo di incidenti per richiesta | `100` (predefinito) | Limite di sicurezza, perché un campo con molti valori non possa aprire incidenti senza limiti |

**Numero massimo di incidenti per richiesta** limita quanti valori di una richiesta vengono letti. Quando più di 50 di loro hanno bisogno di un nuovo incidente insieme, i primi 50 ricevono il proprio, e per gli altri si apre un incidente in più: il titolo dice per quanti valori vale, la descrizione li elenca, e si risolve quando l'ultimo di loro è rientrato. Per gli avvisi vale lo stesso.

Il raggruppamento appartiene al criterio in cui è attivato. Gli altri criteri del monitor non raggruppano: quando uno di essi corrisponde a una richiesta, apre il suo incidente e il suo avviso come farebbe su un monitor in cui nessun criterio raggruppa.

### Sintassi dei percorsi

I percorsi devono iniziare con il prefisso letterale `requestBody.`. Un percorso senza di esso, come `alerts[*].labels.alertname`, non trova alcun valore in nessuna richiesta. L'involucro `{{ }}` è facoltativo: `requestBody.status` e `{{requestBody.status}}` si comportano allo stesso modo.

- `[*]` si espande su un array: un incidente per ogni valore **distinto**. Gli elementi con lo stesso valore condividono un incidente: si apre e resta aperto finché **uno** di essi è ancora attivo, e si risolve quando **tutti** quelli del payload sono ripristinati. **Solo il primo `[*]` di un percorso è un carattere jolly**; `requestBody.groups[*].alerts[*].name` non corrisponde a nulla.
- `[0]` e `[last]` selezionano un singolo elemento, e possono seguire un `[*]`.
- I valori oggetto e array, le stringhe vuote e i valori nulli vengono saltati. `0` e `false` sono chiavi valide.
- Il corpo deve essere un oggetto JSON; un payload il cui livello superiore è un array non viene raggruppato.

### Richieste senza il campo

Una richiesta che corrisponde a un criterio raggruppato ma non ha alcun valore nel suo percorso (il campo manca o è vuoto, contiene un oggetto o un elenco, oppure il corpo non è un oggetto JSON) apre comunque l'incidente e l'avviso di quel criterio: uno solo per l'intero monitor, come farebbe il criterio senza raggruppamento. Lo stesso fa un criterio raggruppato che corrisponde perché le richieste hanno smesso di arrivare. Un titolo che nomina la variabile di raggruppamento, come `{{alertname}}`, la mostra così come è scritta, perché non c'è alcun valore da inserire.

Quell'incidente si risolve, se **Risoluzione automatica dell'incidente** è attiva, quando una richiesta successiva senza il campo segnala il proprio ripristino, o quando una richiesta successiva corrisponde a un altro criterio. Un ripristino del genere non apre nulla di nuovo.

Quando alcuni elementi di un array hanno un valore e altri no, ogni valore apre il proprio incidente, e gli elementi senza valore non aprono nulla di proprio.

La scheda **Riepilogo del monitor** nella **Panoramica** del monitor mostra che cosa ha fatto ogni richiesta, anche quando un criterio l'ha gestita per l'intero monitor o non ha aperto nulla di nuovo.

### La risoluzione è guidata dagli eventi

Un webhook descrive solo ciò che c'è in quel payload, quindi OneUptime non risolve mai un incidente perché la sua chiave ha smesso di comparire. Un incidente viene risolto solo quando un payload dice esplicitamente che quella chiave si è ripristinata. Devono valere entrambe le cose:

1. **Campo che segnala il ripristino** e **Valore che indica il ripristino** sono impostati e corrispondono al payload. Il confronto è esatto e sensibile a maiuscole e minuscole: `Resolved` non corrisponde a `resolved`.
2. L'incidente del criterio ha **Risoluzione automatica dell'incidente** attiva, sotto **Altri campi** nel modulo dell'incidente. Senza questa opzione, gli eventi di ripristino corrispondenti vengono ignorati e gli incidenti restano aperti. (Lo stesso vale per gli avvisi e **Risoluzione automatica dell'avviso**.) Il criterio offline predefinito la ha attiva fin dall'inizio; un incidente che aggiungete voi a un criterio parte con l'opzione disattivata.

Anche un avviso che aggiungete voi a un criterio parte con **Risoluzione automatica dell'avviso** disattivata, quindi un ripristino lascia l'avviso aperto finché l'opzione non viene attivata. **Risolvi automaticamente ogni incidente quando…** indica quali incidenti e avvisi del criterio un ripristino risolve, e nomina ciascuno di quelli che lascerebbe aperti, con un pulsante che attiva la relativa opzione. La scheda **Riepilogo del monitor** nella **Panoramica** del monitor nomina ogni incidente e avviso che un ripristino ha lasciato aperto, e perché.

Un rientro risolve solo gli incidenti e gli avvisi del criterio che lo legge: quello i cui **Campo che segnala il ripristino** e **Valore che indica il ripristino** corrispondono al payload. Gli incidenti e gli avvisi di un altro criterio per lo stesso valore restano aperti, e quelli di un criterio che lascia vuoti quei campi si risolvono a mano.

**Numero massimo di incidenti per richiesta** limita quanti valori di un payload possono aprire un incidente: i primi che sono attivi, nell'ordine del payload. Un valore conta una volta, per quanti elementi lo abbiano. I valori ripristinati non contano, e i loro incidenti si risolvono ovunque si trovino nel payload. Se sono attivi più valori, per gli altri non si apre nulla di nuovo, e la scheda **Riepilogo del monitor** dice quanti sono.

> [!NOTE]
> Un monitor con un criterio che raggruppa per un campo del payload valuta ogni richiesta che riceve, una alla volta e nell'ordine in cui sono arrivate, quindi una raffica di avvisi e rientri apre e risolve l'incidente e l'avviso di ogni valore. Fino a 1.000 richieste, o 16 MB, attendono di essere valutate; oltre, le più vecchie in attesa vengono saltate, e la scheda **Riepilogo del monitor** dice quante. Indica anche il limite raggiunto, e un'installazione self-hosted può modificarli entrambi: vedete [Note per l'installazione self-hosted](#note-per-linstallazione-self-hosted). Un monitor senza raggruppamento valuta solo la più recente delle richieste che lo attendono.

> [!NOTE]
> Se **Campo che segnala il ripristino** contiene `[*]` ma **Apri un incidente separato per ogni…** no, una richiesta è ripristinata solo quando ogni elemento di quell'array lo dice. Con `requestBody.alerts[*].status` e `resolved`, un incidente raggruppato per `requestBody.groupLabels.alertname` si risolve quando tutti gli avvisi di una richiesta sono risolti, e resta aperto finché uno è ancora attivo.

> [!WARNING]
> Un percorso di ripristino senza `[*]` viene valutato sull'intero payload, quindi un `status: resolved` a livello di payload risolve ogni chiave di quel payload, compresi gli avvisi il cui stato è ancora attivo.

### Dare un nome agli incidenti

La chiave di raggruppamento è esposta ai modelli di incidente e di avviso come una variabile che prende il nome dall'**ultimo segmento del percorso**:

| Percorso | Variabile |
| ---------------------------------------- | ----------------- |
| `requestBody.alerts[*].labels.alertname` | `{{alertname}}`   |
| `requestBody.alerts[*].fingerprint`      | `{{fingerprint}}` |
| `requestBody.commonLabels.severity`      | `{{severity}}`    |

Accanto è disponibile l'intero payload, quindi funzionano sia un titolo di incidente `{{alertname}}` sia una descrizione che fa riferimento a `{{requestBody.commonAnnotations.summary}}`. Consultate [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating).

> [!WARNING]
> Il nome della variabile fa parte dell'identità che OneUptime usa per abbinare un evento di ripristino a un incidente aperto. Cambiare il percorso di raggruppamento con uno dall'ultimo segmento diverso lascia orfani tutti gli incidenti aperti con il percorso precedente: non si possono più risolvere automaticamente e vanno chiusi a mano.

`[*]` funziona **solo** nei due campi dei percorsi di raggruppamento. Altrove non si risolve, e un segnaposto non risolto viene stampato **così com'è** invece di essere svuotato: un titolo `{{requestBody.alerts[*].labels.alertname}}` appare con le parentesi graffe. Un titolo `{{requestBody.alerts[0].annotations.summary}}` si risolve, ma legge sempre il primo avviso del payload, non quello per cui è stato aperto questo incidente. Preferite la variabile di raggruppamento più i campi condivisi `commonAnnotations` del payload.

### Esempio completo

Per una configurazione completa di Alertmanager, consultate [Prometheus Alertmanager](/docs/integrations/prometheus-alertmanager). Per Grafana, consultate [Grafana](/docs/integrations/grafana).

### Mantenerlo controllato durante gli incidenti

Un incidente che qualcuno dichiara su questo monitor — da uno dei suoi avvisi, per esempio, con **Dichiara incidente** — ne mette in pausa i controlli finché l'incidente non viene risolto, quindi le richieste che arrivano nel frattempo non vengono valutate: non aprono né risolvono avvisi. Ciascuna viene comunque elencata nei **Log di monitoraggio** del monitor, così come è arrivata, con il motivo per cui non è stata valutata.

Per un monitor a cui altri sistemi inviano i loro avvisi, un incidente su un avviso non dovrebbe impedirgli di leggere il successivo. Aprite le **Impostazioni** del monitor e, sotto **Durante gli incidenti**, attivate **Continua il monitoraggio durante gli incidenti**: gli incidenti dichiarati su di esso lo lasciano allora controllato, compresi quelli già aperti. Per mantenerlo controllato per un solo incidente, togliete la spunta a **Metti in pausa il monitoraggio** quando lo dichiarate. Vedete [Monitoraggio mentre un incidente è aperto](/docs/incidents/declaring-incidents#monitoraggio-mentre-un-incidente-è-aperto).

## Pubblicare su Slack senza chiamare nessuno

Un ambiente di staging, o un prodotto i cui problemi possono aspettare, può voler pubblicare una richiesta in un canale di chat senza chiamare nessuno. Lo fa un avviso che non nomina alcuna policy di reperibilità: viene pubblicato su Slack, Microsoft Teams, Mattermost o Matrix tramite le regole dell'area di lavoro del progetto, e non avvia alcuna escalation.

:::steps
1. Aprite il criterio e, in **Azioni**, attivate **Quando i filtri corrispondono, crea un avviso.** Lasciate vuote le sue **Policy di reperibilità**.
2. Scrivete nell'avviso ciò che dice la richiesta, come `{{requestBody.commonAnnotations.summary}}` nella sua descrizione. Vedete [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating).
3. In **Avvisi → Area di lavoro → Slack**, aggiungete una regola per gli avvisi di questo monitor e attivate **Pubblica in canali esistenti**. Prima, Slack deve essere [collegato al progetto](/docs/workspace-connections/slack).
:::

Un avviso che non nomina alcuna policy di reperibilità può comunque chiamare qualcuno tramite le regole del progetto. Controllate che nessuna regola in **Avvisi → Regole → Regole di reperibilità** chiami qualcuno per questi avvisi, e che nessuna regola in **Avvisi → Regole → Regole degli incidenti** dichiari un incidente a partire da essi.

Per pubblicare senza creare un avviso, attivate solo **Quando i filtri corrispondono, modifica lo stato del monitor.**, e aggiungete invece la regola in **Monitor → Area di lavoro → Slack**. Il canale viene allora a sapere solo che lo stato del monitor è cambiato, senza nulla della richiesta, e solo quando cambia: altre richieste mentre il monitor è già in quello stato non pubblicano nulla.

### Chiamare solo fuori dall'orario di lavoro

Due criteri con gli stessi filtri si dividono la settimana, in quest'ordine:

1. Il primo pubblica durante l'orario di lavoro. Nelle sue **Impostazioni**, attivate **Valuta questi criteri solo in determinati giorni e orari**, e scegliete i giorni, gli orari e il **Fuso orario**. Il suo avviso non nomina alcuna policy di reperibilità.
2. Il secondo chiama il resto del tempo. Non ha orari, e il suo avviso nomina la vostra policy di reperibilità.

Il primo criterio che corrisponde a una richiesta decide cosa succede. Fuori dai suoi orari il primo criterio viene saltato, quindi il secondo corrisponde di notte e nei fine settimana, e solo allora viene chiamato qualcuno. Vedete [Solo in certi giorni e orari](/docs/monitor/criteria-and-statuses#solo-in-certi-giorni-e-orari).

- Una richiesta viene valutata quando arriva, in base agli orari di quel momento. Un problema che inizia alle 16:55 chiama qualcuno dopo le 17:00 solo se il mittente lo invia di nuovo, come fa Alertmanager una volta ogni `repeat_interval`.
- Un avviso con **Risoluzione automatica dell'avviso** attiva si risolve quando una richiesta corrisponde a un altro criterio. La prima richiesta dopo l'inizio dell'orario di lavoro corrisponde al primo criterio, quindi risolve l'avviso della notte e ne apre uno che non chiama nessuno. Lasciate **Risoluzione automatica dell'avviso** disattivata sull'avviso del secondo criterio per tenerlo aperto finché qualcuno non lo risolve.

## Servizi che verificano prima l'URL

Alcuni servizi verificano un nuovo endpoint prima di consegnargli qualcosa: gli inviano una richiesta, e consegnano solo quando risponde come si aspettano. OneUptime risponde da sé a queste verifiche, quindi basta incollare l'**Heartbeat URL** del monitor nel servizio.

| Servizio | La verifica | Che cosa risponde OneUptime |
| --- | --- | --- |
| Azure Event Grid, schema Event Grid | Un `SubscriptionValidationEvent` | Il suo `validationCode`, come `validationResponse` |
| Azure Event Grid, schema CloudEvents | Una richiesta `OPTIONS` che indica la sua origine | `WebHook-Allowed-Origin`, con quell'origine |
| API Events di Slack | Una richiesta `url_verification` | La sua `challenge` |
| Notifiche di modifica di Microsoft Graph | Un `POST` con un `validationToken` | Il token, come `text/plain` |
| Event hook di Okta | Un `GET` con `X-Okta-Verification-Challenge` | La challenge, come `verification` |

Una verifica riceve risposta solo sull'URL proprio di un monitor, e solo quando la richiesta conta: in un progetto che richiede un segreto a ogni richiesta, una verifica che non ne invia è rifiutata con `401`, come qualsiasi richiesta, quindi il servizio deve inviare il segreto in un'intestazione. La risposta contiene ciò che il servizio ha inviato perché gli sia restituito, e nient'altro della richiesta, e solo quando ha la forma che il servizio gli dà.

Una verifica arriva al monitor come qualsiasi richiesta: i suoi criteri la valutano e compare nella **Panoramica** del monitor; la verifica CloudEvents riceve risposta e nient'altro. L'ingress richieste in arrivo di una sonda risponde a una verifica come a qualsiasi richiesta, con `{}`, quindi inviate questi servizi all'URL proprio di OneUptime.

## Sottoscrivere Amazon SNS o Azure Event Grid

Amazon SNS non invia nulla a un nuovo endpoint finché qualcuno non conferma la sottoscrizione aprendo un link che vi invia. Anche Azure Event Grid invia un link simile, a un endpoint che non risponde alla sua verifica, e OneUptime vi risponde. Quando arriva un link ancora da aprire, la scheda **Riepilogo del monitor** nella **Panoramica** del monitor mostra che cosa attende il servizio, il topic e un pulsante che apre il link in una nuova scheda del browser.

| Servizio | La richiesta | Pulsante | Validità del link |
| --- | --- | --- | --- |
| Amazon SNS | `SubscriptionConfirmation`, per una nuova sottoscrizione HTTPS | **Conferma sottoscrizione** | Due giorni |
| Amazon SNS | `UnsubscribeConfirmation`, quando la sottoscrizione viene eliminata | **Ripristina sottoscrizione** | Due giorni |
| Azure Event Grid | `SubscriptionValidationEvent`, per una nuova sottoscrizione di eventi tramite webhook | **Convalida sottoscrizione** | 10 minuti |

Il pulsante resta finché non arriva la prossima richiesta del monitor, anche dopo che avete aperto il link. Quando il tempo del link è scaduto, la scheda spiega invece come ottenerne uno nuovo. Se nel frattempo sono arrivate richieste più recenti, aprite **Log di monitoraggio** e fate clic su **Visualizza riepilogo** nella riga della richiesta.

Il link, e il token che contiene, vengono conservati senza mascheramento ovunque sia conservata la richiesta: i suoi dettagli, i suoi log e gli incidenti e gli avvisi che apre. Il link non può fare altro che avviare le consegne a questo monitor. Conta solo un link all'indirizzo del servizio stesso: qualsiasi altro viene mascherato come di consueto e non riceve alcun pulsante.

### Amazon SNS

:::steps
1. Nella console di Amazon SNS, aprite il topic e scegliete **Create subscription**. Scegliete `HTTPS` come protocollo e incollate l'**Heartbeat URL** del monitor come endpoint.
2. Aprite la **Panoramica** del monitor e fate clic su **Conferma sottoscrizione** nella scheda **Riepilogo del monitor**. Nella console SNS, lo stato della sottoscrizione passa da **Pending confirmation** a confermata.
:::

SNS invia i suoi messaggi come JSON etichettato `text/plain`, e il monitor li legge come JSON, quindi criteri, modelli e raggruppamento degli incidenti possono usarne i campi, come `{{requestBody.Subject}}` e `{{requestBody.Message}}`. Il JSON proprio di una notifica, come quello di un allarme CloudWatch, arriva come testo in `Message`.

Se la scheda dice che il link non si può più aprire, selezionate la sottoscrizione nella console SNS e scegliete **Request confirmation**. SNS elimina una sottoscrizione che non viene confermata entro 48 ore; in quel caso, create di nuovo la sottoscrizione.

### Azure Event Grid

:::steps
1. Nel portale di Azure, aprite la risorsa di cui volete ricevere gli eventi e aggiungete una sottoscrizione di eventi. Scegliete **Event Grid Schema** o **Cloud Event Schema v1.0** come schema degli eventi, **Web Hook** come tipo di endpoint e l'**Heartbeat URL** del monitor come endpoint.
2. Create la sottoscrizione di eventi. OneUptime risponde alla verifica di Event Grid, quindi la sottoscrizione viene convalidata alla creazione e i suoi eventi cominciano ad arrivare.
:::

Event Grid convalida un endpoint che gli restituisce un codice, o il cui proprietario apre il link che invia. OneUptime restituisce il codice, quindi la scheda **Riepilogo del monitor** offre **Convalida sottoscrizione** solo per una convalida a cui OneUptime non ha risposto: apritela entro 10 minuti. Il link punta a Event Grid sulla porta 553, che un firewall davanti al vostro browser deve consentire. Se prima passano 10 minuti, la sottoscrizione di eventi non va a buon fine: createla di nuovo.

## Buone pratiche

1. **Impostate bene la finestra di tempo**: se il vostro cron job gira ogni 5 minuti, impostate la soglia "Non ricevuto in minuti" a 10–15 minuti per assorbire ritardi occasionali, e mettete quel criterio per primo.
2. **Includete dati significativi**: inviate informazioni di stato nel corpo della richiesta, così potete impostare criteri dettagliati.
3. **Usate POST con `Content-Type: application/json`**: tutto ciò che legge dentro il corpo dipende da questo.
4. **Non mescolate i due compiti su un monitor**: un monitor che riceve avvisi guidati dagli eventi non ha una cadenza regolare, quindi un criterio "Non ricevuto in minuti" su di esso oscillerebbe. Usate un monitor separato per l'interruttore a uomo morto.
5. **Monitorate il monitor**: assicuratevi che il servizio che invia le richieste gestisca bene gli errori, così le richieste fallite non passano inosservate.
6. **Mantenete controllato un ricevitore di eventi durante gli incidenti**: su un monitor che riceve avvisi da un altro sistema, attivate **Continua il monitoraggio durante gli incidenti** nelle sue **Impostazioni**, così un incidente dichiarato su di esso non lo mette in pausa. Vedete [Mantenerlo controllato durante gli incidenti](#mantenerlo-controllato-durante-gli-incidenti).

## Risoluzione dei problemi

:::details Il mittente riceve un 200, ma sul monitor non compare nulla
Il `200` viene inviato prima che la richiesta sia convalidata, quindi non dimostra che sia stata accettata. Controllate che la chiave segreta nell'URL corrisponda all'**Heartbeat URL** del monitor, e che il monitor non sia disattivato. Poi guardate la cronologia del monitor per vedere se le richieste arrivano.
:::

:::details Le richieste arrivano, ma il monitor non apre avvisi mentre un incidente è aperto
Un incidente dichiarato a mano sul monitor ne mette in pausa i controlli, quindi le sue richieste vengono elencate nei suoi **Log di monitoraggio** come **Non valutato: il monitoraggio è in pausa a causa di un incidente**, e il banner sulle sue pagine lo dice. Attivate **Continua il monitoraggio durante gli incidenti** nelle sue **Impostazioni**: i suoi controlli ripartono subito, e le richieste successive vengono valutate. Le richieste elencate mentre era in pausa non vengono valutate dopo. Vedete [Mantenerlo controllato durante gli incidenti](#mantenerlo-controllato-durante-gli-incidenti).
:::

:::details Il mio mittente riceve un 401
Il progetto richiede un segreto a ogni richiesta, e la richiesta non ne ha inviato nessuno, o ne ha inviato uno che non è del progetto: la risposta dice quale dei due. Inviate uno dei segreti del progetto nell'intestazione `X-OneUptime-Secret` o come token Bearer, come mostra [Richiedere un segreto a ogni richiesta](#richiedere-un-segreto-a-ogni-richiesta). Una richiesta rifiutata non raggiunge mai il monitor. Riceve `401` anche con uno dei segreti del progetto limitato ad altri monitor, e per una richiesta firmata la cui firma ha più di 5 minuti, è già stata inviata, o è stata fatta con un altro segreto o su un corpo cambiato lungo il percorso.
:::

:::details Il mio mittente riceve un 429
Il suo indirizzo ha inviato a un monitor più di 10 segreti o firme errati diversi in 15 minuti, quindi ogni richiesta con un segreto che invia a quel monitor viene rifiutata fino all'ora della sua intestazione `Retry-After`. Un mittente che firma con un segreto errato produce ogni volta una nuova firma errata e arriva presto qui: dategli un segreto che il monitor accetta, come mostra [Richiedere un segreto a ogni richiesta](#richiedere-un-segreto-a-ogni-richiesta), e le sue richieste vengono accettate quando il tempo è scaduto.
:::

:::details Il monitor non riceve più richieste da quando è richiesto un segreto
I suoi mittenti non inviano alcun segreto, o ne inviano uno errato, quindi ogni loro richiesta viene rifiutata. Una riga sotto l'**Heartbeat URL** del monitor dice quando è arrivata l'ultima richiesta rifiutata, e **Richieste senza segreto** elenca ogni monitor che ne ha ricevuta una nelle ultime 24 ore, e perché. Inviate uno dei segreti del progetto da quei mittenti, come mostra [Richiedere un segreto a ogni richiesta](#richiedere-un-segreto-a-ogni-richiesta).
:::

:::details Il monitor non va mai offline quando gli heartbeat si fermano
Solo un criterio **Richiesta in arrivo** (**Non ricevuto in minuti**) può accorgersi del silenzio. Aggiungetene uno se manca, e trascinatelo sopra i criteri predefiniti: il criterio online predefinito corrisponde all'ultima richiesta a ogni controllo in background, e decide il primo criterio che corrisponde.
:::

:::details Un filtro Corpo della Richiesta non corrisponde mai
Inviate `Content-Type: application/json`, e scrivete il valore come JSON compatto: `"status":"firing"`, senza spazio dopo i due punti. Senza un tipo di contenuto JSON, di modulo o `text/plain`, il corpo è vuoto e un filtro su di esso non corrisponde mai.
:::

:::details Un servizio dice che l'URL non ha risposto alla sua verifica
Date al servizio l'**Heartbeat URL** del monitor, su OneUptime stesso e non su una sonda. Se il progetto richiede un segreto a ogni richiesta, la verifica è rifiutata con `401` a meno che il servizio non invii il segreto. Poi fate verificare di nuovo l'URL al servizio: riceve risposta subito.
:::

:::details Un filtro Intestazione della richiesta non corrisponde mai
Nomi e valori delle intestazioni vengono confrontati per intero. Indicate il valore completo, come `application/json; charset=utf-8`, invece di una sua parte.
:::

:::details Amazon SNS dice che la sottoscrizione è in attesa di conferma
Fate clic su **Conferma sottoscrizione** nella scheda **Riepilogo del monitor** della **Panoramica** del monitor. Se nel frattempo sono arrivate richieste più recenti, aprite **Log di monitoraggio** e fate clic su **Visualizza riepilogo** nella riga della conferma. Con **Conserva il contenuto della richiesta** disattivato, il monitor non conserva alcun corpo, quindi nemmeno il link: attivatelo nelle **Impostazioni** del monitor, e l'ultima richiesta viene mostrata di nuovo con il suo link.
:::

:::details Il mittente riceve un 500
La richiesta dichiara `Content-Type: application/json` ma il suo corpo non è un oggetto né un array JSON. Inviate JSON valido, oppure un tipo di contenuto diverso.
:::

## Note per l'installazione self-hosted

Un monitor che raggruppa per un campo del payload tiene ogni richiesta in Valkey finché non arriva il suo turno, o in PostgreSQL su un server senza Valkey. In un'installazione self-hosted, tre impostazioni lo limitano. Con Docker Compose impostatele in `config.env`; con Helm, sotto `incomingRequests` nei valori del chart, che dà le stesse ai pod dell'app e dei worker:

| Impostazione | Valore Helm | Predefinito | Intervallo | Cosa limita |
| --- | --- | --- | --- | --- |
| `INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR` | `incomingRequests.maxPendingRequestsPerMonitor` | `1000` | da `10` a `100000` | Le richieste che un monitor tiene in attesa. Oltre, le più vecchie in attesa vengono saltate. |
| `INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR` | `incomingRequests.maxPendingMegabytesPerMonitor` | `16` | da `1` a `512` | I megabyte di richieste che un monitor tiene in attesa. Oltre, le più vecchie in attesa vengono saltate. |
| `INCOMING_REQUEST_MAX_REQUESTS_PER_JOB` | `incomingRequests.maxRequestsPerJob` | `100` | da `1` a `1000` | Le richieste che un job valuta prima che il job del monitor torni in coda, dietro ogni job già in attesa. |

Alzate le prime due per mittenti che inviano raffiche più forti, come uno switch di core che cade e fa scattare migliaia di avvisi in una volta, e abbassate la seconda per un Valkey piccolo. Quando delle richieste vengono saltate, la scheda **Riepilogo del monitor** dice quale limite è stato raggiunto. Un valore che non è un numero intero nel suo intervallo non viene usato: si usa quello predefinito, e l'app registra un avvertimento che nomina l'impostazione.

## Passi successivi

:::cards
- [Prometheus Alertmanager](/docs/integrations/prometheus-alertmanager): Una configurazione completa per gli avvisi in arrivo.
- [Grafana](/docs/integrations/grafana): La stessa cosa, per gli avvisi di Grafana.
- [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating): Tutte le variabili disponibili in titoli e descrizioni.
- [Espressioni JavaScript](/docs/monitor/javascript-expression): Sintassi delle espressioni e regole sulle virgolette.
:::
