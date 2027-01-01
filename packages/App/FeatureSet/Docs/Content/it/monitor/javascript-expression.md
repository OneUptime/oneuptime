# Espressioni JavaScript

Un filtro di criterio **Espressione JavaScript** decide se il criterio di un monitor è soddisfatto con una riga di JavaScript invece di un confronto fisso. Usatelo quando i filtri integrati non riescono a esprimere la condizione — un campo annidato in una risposta JSON, due valori confrontati tra loro, o più controlli combinati con `&&` e `||`.

:::cards
- [Come funziona](#come-funziona): I segnaposto vengono compilati, poi l'espressione viene eseguita.
- [Variabili](#variabili-per-tipo-di-monitor): Cosa vi dà ogni tipo di monitor.
- [Esempi](#esempi): Espressioni per API, richieste in arrivo e database.
- [Regole sulle virgolette](#regole-sulle-virgolette): L'errore che fanno quasi tutti.
:::

## Come funziona

Prima che l'espressione venga eseguita, ogni segnaposto `{{variable}}` al suo interno viene sostituito con il valore dell'ultimo controllo del monitor — come testo semplice. Il risultato viene poi eseguito come JavaScript. Se restituisce un valore vero (truthy), il filtro corrisponde; qualsiasi altra cosa, compreso un errore, significa che non corrisponde.

```mermaid title="Da un controllo a un filtro che corrisponde"
flowchart TB
    check["Risultato del controllo"] --> fill["Compilare i segnaposto come testo"]
    fill --> run["Eseguire l'espressione"]
    run --> result{"Truthy?"}
    result -->|Sì| match["Il filtro corrisponde"]
    result -->|"No, o un errore"| nomatch["Il filtro non corrisponde"]
```

Un segnaposto sta per il suo valore. Tra virgolette diventa parte della stringa; senza virgolette è il valore stesso, come un numero o un booleano — vedete [Regole sulle virgolette](#regole-sulle-virgolette). Le espressioni vengono eseguite sul server OneUptime, in una sandbox isolata.

## Aggiungere un filtro Espressione JavaScript

:::steps
### Aprire i criteri

Sul monitor, aprite **Configurazione → Criteri** e fate clic su **Modifica criteri**, oppure usate il passaggio **Criteri** di **Crea monitor**. Lavorate nel criterio che volete cambiare, oppure fate clic su **Aggiungi criteri** per uno nuovo.

### Aggiungere un filtro

In **Filtri**, fate clic su **Aggiungi filtro** e impostate il suo **Tipo di filtro** su **Espressione JavaScript**. La **Condizione del filtro** è **Risulta vero**.

### Scrivere l'espressione

Inserite l'espressione in **Valore**, usando le [variabili del tipo di monitor](#variabili-per-tipo-di-monitor). Il link sotto il filtro, **Read documentation for using JavaScript expressions here.**, apre questa pagina.

### Salvare

Salvate il monitor. Il filtro viene valutato al controllo successivo del monitor.
:::

## Variabili per tipo di monitor

Le espressioni JavaScript sono offerte per i monitor di tipo Sito web, API, Richiesta in arrivo, Email in arrivo, Query SQL e Database Health.

### Monitor di siti web e API

| Variabile | Descrizione | Tipo |
| --- | --- | --- |
| `responseBody` | Il corpo della risposta. Se il corpo della risposta è JSON viene analizzato; altrimenti, come per HTML o XML, è una stringa. | `string` o `JSON` |
| `responseHeaders` | Le intestazioni della risposta, con i nomi in minuscolo. | `Dictionary<string>` |
| `responseStatusCode` | Il codice di stato della risposta. | `number` |
| `responseTimeInMs` | Il tempo di risposta in millisecondi. | `number` |
| `isOnline` | Se il monitor considera la risposta online. | `boolean` |

### Monitor delle richieste in arrivo

| Variabile | Descrizione | Tipo |
| --- | --- | --- |
| `requestBody` | Il corpo della richiesta. | `string` o `JSON` |
| `requestHeaders` | Le intestazioni della richiesta tranne `Cookie`, con i nomi in minuscolo. | `Dictionary<string>` |

### Monitor delle query SQL

| Variabile | Descrizione | Tipo |
| --- | --- | --- |
| `rowCount` | Il numero di righe restituite dalla query. | `number` |
| `scalarValue` | La prima colonna della prima riga. | qualsiasi |
| `firstRow` | La prima riga, come coppie colonna/valore. | `JSON` |
| `executionTimeInMs` | Quanto è durata la query, in millisecondi. | `number` |
| `queryError` | L'errore della query, se c'è stato. | `string` |
| `isOnline` | Se il database era raggiungibile e la query è riuscita. | `boolean` |

### Monitor dello stato dei database

`isOnline`, `engineVersion`, `connectionError`, `collectedGroups`, `unavailableGroups` e `metrics`. Vedete [Variabili delle espressioni JavaScript](/docs/monitor/database-health-monitor#variabili-delle-espressioni-javascript) nella pagina del monitor dello stato dei database.

### Monitor delle email in arrivo

`emailSubject`, `emailFrom`, `emailTo`, `emailBody` ed `emailHeaders` contengono l'email. La maggior parte dei controlli non ha bisogno di un'espressione: usate i tipi di filtro per le email — vedete [Monitor email in arrivo](/docs/monitor/incoming-email-monitor#tipi-di-filtro-disponibili).

## Esempi

Ogni riga qui sotto è un'espressione completa. Per un corpo di risposta JSON come questo:

```json
{
  "item": "hello",
  "count": 3,
  "items": [{ "name": "hello" }]
}
```

| Espressione | Corrisponde quando |
| --- | --- |
| `"{{responseBody.item}}" === "hello"` | Il campo `item` vale `hello`. |
| `{{responseBody.count}} > 2` | Il campo `count` è maggiore di 2. |
| `"{{responseBody.items[0].name}}" === "hello"` | Il primo elemento di `items` ha il nome `hello`. |
| `{{responseStatusCode}} === 200 && {{responseTimeInMs}} < 500` | Lo stato è 200 e la risposta ha impiegato meno di mezzo secondo. |
| `/hel+o/.test("{{responseBody.item}}")` | Il campo `item` corrisponde a un'espressione regolare. |
| `"{{responseHeaders.content-type}}".startsWith("application/json")` | La risposta è JSON. I nomi delle intestazioni sono in minuscolo. |

Combinate le condizioni con `&&` e `||`, e raggruppatele con le parentesi:

```javascript
({{responseStatusCode}} === 200 || {{responseStatusCode}} === 204) && {{responseTimeInMs}} < 1000
```

Per un monitor delle richieste in arrivo che riceve `{"status": "degraded", "region": "eu"}` come `Content-Type: application/json`:

```javascript
"{{requestBody.status}}" === "degraded" && "{{requestBody.region}}" === "eu"
```

Per un monitor delle query SQL la cui query restituisce un conteggio, avvisare su un conteggio alto o una query lenta:

```javascript
{{scalarValue}} > 50 || {{executionTimeInMs}} > 2000
```

Per un monitor dello stato dei database, leggete una metrica scrivendo il nome della serie, con i suoi punti, dentro le parentesi graffe, oppure indicizzando l'intero oggetto `metrics` — funzionano entrambi i modi:

```javascript
{{metrics}}['oneuptime.monitor.database.connections.used.percent'] > 90
```

## Regole sulle virgolette

`{{var}}` viene sostituito con il valore. Per confrontare una stringa, mettetela tra virgolette, come in `"{{responseBody.item}}" === "hello"`; per confrontare un numero, lasciatelo senza, come in `{{responseStatusCode}} === 200`.

| Tipo di valore | Come scriverlo | Esempio |
| --- | --- | --- |
| Stringa | Tra virgolette | `"{{responseBody.status}}" === "ok"` |
| Numero | Senza virgolette | `{{responseTimeInMs}} < 500` |
| Booleano | Senza virgolette | `{{isOnline}} === true` |
| Oggetto o array | Senza virgolette, poi indicizzato | `{{responseHeaders}}['content-type']` |

Tre cose a cui fare attenzione:

- **Un segnaposto da solo tra virgolette è sempre vero.** `"{{responseBody.healthy}}"` è la stringa non vuota `"false"` quando il campo è `false`. Confrontatelo: `"{{responseBody.healthy}}" === "true"`, oppure lasciatelo senza virgolette: `{{responseBody.healthy}} === true`.
- **I valori vengono sottoposti a escape.** Una virgoletta doppia o un a capo in un valore non termina la stringa troppo presto, quindi `"{{responseBody}}".includes("Sign in")` trova testo in un'intera pagina HTML. Senza un'espressione, il filtro **Corpo della Risposta** fa lo stesso.
- **Un percorso mancante resta com'è scritto.** Se il controllo non ha quel campo, `{{responseBody.item}}` resta così com'è nell'espressione, il che di solito è un errore di sintassi — quindi il filtro non corrisponde.

## Limiti

Un'espressione che genera un errore non corrisponde, e l'errore viene scritto nel log del server OneUptime.

Un'espressione ha 5 secondi per essere eseguita e 128 MB di memoria, e con i suoi valori inseriti può essere lunga 16 MB di testo. Una che ha bisogno di più non dà risposta, quindi il suo criterio non viene giudicato in quel controllo, a meno che non lo decidano gli altri suoi filtri: non apre nulla, ciò che ha aperto resta aperto, e lo stato che ha impostato rimane. I **Log di monitoraggio** dicono perché. Se dura un'ora, i proprietari del monitor vengono avvisati una volta.

## Risoluzione dei problemi

:::details L'espressione non corrisponde mai
Controllate prima il percorso: un segnaposto per un percorso che non c'è nel risultato del controllo non viene compilato, il che di solito è un errore di sintassi, e un errore non corrisponde mai. Poi controllate le virgolette: tra virgolette un numero è una stringa, quindi `"{{responseStatusCode}}" === 200` non corrisponde mai.
:::

:::details L'espressione corrisponde sempre
Un segnaposto da solo tra virgolette è una stringa non vuota, che è sempre truthy. Confrontatelo con un valore.
:::

## Passaggi successivi

:::cards
- [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating): Usare gli stessi segnaposto nei titoli e nelle descrizioni degli incidenti.
- [Monitor API](/docs/monitor/api-monitor): Controllare un endpoint HTTP e la sua risposta.
- [Monitor richieste in arrivo](/docs/monitor/incoming-request-monitor): Valutare le richieste che altri sistemi vi inviano.
:::
