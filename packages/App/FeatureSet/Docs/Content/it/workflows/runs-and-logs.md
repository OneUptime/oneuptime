# Esecuzioni del flusso di lavoro

Ogni volta che un flusso di lavoro viene eseguito, OneUptime salva un resoconto di ciò che è successo: quando è stato eseguito, se ha funzionato e cosa ha ricevuto e restituito ogni blocco. Quel resoconto si chiama **esecuzione**. Le esecuzioni servono a confermare che un flusso di lavoro ha funzionato, a fare il debug di uno che non ha funzionato e a ripercorrere l'attività passata.

:::cards
- [Stati di un'esecuzione](#stati-di-unesecuzione): Cosa significano Programmato, In attesa, Eseguito e gli altri stati.
- [Leggere un'esecuzione](#leggere-unesecuzione): Segui il percorso di un'esecuzione, blocco per blocco.
- [Sapere quando un flusso di lavoro va in errore](#sapere-quando-un-flusso-di-lavoro-va-in-errore): I suoi proprietari vengono avvisati una volta, e un'altra quando torna a funzionare.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Un flusso di lavoro che non è partito, un blocco mai eseguito, un valore arrivato vuoto.
:::

## Dove trovarle

| Pagina                                               | Cosa vedi                                                                                          |
| ---------------------------------------------------- | -------------------------------------------------------------------------------------------------- |
| **Flussi di lavoro → Esecuzioni**         | Ogni esecuzione di ogni flusso di lavoro del progetto. Filtra per nome del flusso di lavoro, stato e data.         |
| **Flusso di lavoro → Esecuzioni**         | Solo le esecuzioni di questo flusso di lavoro. Qui c'è un filtro **ID esecuzione** invece di un filtro per flussi di lavoro. |
| **Una singola esecuzione**                           | Si apre con il pulsante **Visualizza log** su una riga: le righe in sé non sono cliccabili.         |

Avviare un'esecuzione dal **Costruttore** apre la stessa vista **Esecuzione del flusso di lavoro**, che già segue l'esecuzione, così la vedi accadere invece di doverla cercare dopo.

Per riprovare un'esecuzione con gli stessi valori, premi Esegui di nuovo nella sua vista o nel menu ⋯ della sua riga. Una nuova esecuzione parte dal trigger con ciò con cui è partita quell'esecuzione, quindi il payload di un webhook non deve essere inviato di nuovo, ed esegue il flusso di lavoro così com'è ora, quindi puoi modificare un passaggio e riprovare subito. I suoi passaggi vengono eseguiti davvero e, finché il flusso di lavoro è disattivato, è un'esecuzione di prova. Il pannello di esecuzione del flusso di lavoro nel Builder offre i valori dell'ultima esecuzione allo stesso modo. Il test di un singolo passaggio si riesegue dal passaggio. Un'esecuzione partita con più di 1 MB di valori non può essere rieseguita, e nemmeno un'esecuzione precedente al momento in cui OneUptime ha iniziato a conservare questi valori. Sono cifrati e nessuno può leggerli tramite l'API.

## Stati di un'esecuzione

```mermaid title="Gli stati che attraversa un'esecuzione"
stateDiagram-v2
    state "Programmato" as Scheduled
    state "In esecuzione" as Running
    state "In attesa" as Waiting
    state "Eseguito" as Executed
    state "Errore" as Failed
    state "Tempo scaduto" as TimedOut
    [*] --> Scheduled: scatta il trigger
    Scheduled --> Running: un esecutore la<br/>prende in carico
    Scheduled --> Failed: non presa<br/>in carico<br/>entro 5 minuti
    Running --> Waiting: un blocco Sleep
    Waiting --> Running: il tempo è scaduto
    Running --> Executed: è arrivata<br/>alla fine
    Running --> Failed: un blocco<br/>ha fermato<br/>l'esecuzione
    Running --> TimedOut: ha esaurito<br/>il tempo
    Executed --> [*]
    Failed --> [*]
    TimedOut --> [*]
```

| Stato                               | Cosa significa                                                                                                                                                                                                                                                        |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Programmato**                     | Il trigger è scattato e l'esecuzione è in coda in attesa di un esecutore. Di solito una frazione di secondo. Un'esecuzione ancora programmata dopo 5 minuti fallisce: nessuno l'ha presa in carico.                                                                   |
| **In esecuzione**                   | Il flusso di lavoro è in corso.                                                                                                                                                                                                                                               |
| **In attesa**                       | L'esecuzione è ferma su un blocco **Pausa** e riprenderà da sola. Mentre attende non occupa nessun worker.                                                                                                                                                           |
| **Eseguito**                        | L'esecuzione è arrivata alla fine senza errori. È lo stato di successo: la pillola dice **Eseguito**, non «Riuscito».                                                                                                                                                 |
| **Errore**                          | Un blocco ha fermato l'esecuzione, o è fallito senza nulla collegato alla sua uscita **Errore**. Si usa anche quando un'esecuzione in coda non viene mai presa in carico, quando si perde la ripresa di un'esecuzione in pausa e quando il flusso di lavoro è stato disattivato o archiviato mentre l'esecuzione attendeva su un blocco **Pausa**. |
| **Tempo scaduto**                   | L'esecuzione è durata più del consentito: 2 minuti per impostazione predefinita. Vedi [Quanto può durare un'esecuzione](/docs/workflows/configuration#quanto-può-durare-unesecuzione).                                                                                       |
| **Esecuzione oltre il piano attuale** | Il progetto ha esaurito le esecuzioni dei flussi di lavoro degli ultimi 30 giorni, oppure l'abbonamento non è pagato. L'esecuzione viene registrata ma non eseguita, e non conta tra quelle esecuzioni. Solo OneUptime Cloud.                                       |
| **Non pianificata**                 | Il flusso di lavoro è stato salvato con una pianificazione che non è un'espressione cron valida, o che nomina una variabile che non ne contiene una. La nuova pianificazione non è stata applicata: il flusso di lavoro mantiene quella che aveva, se ne aveva una. Il log della riga dice cosa non va. Non è un'esecuzione, quindi non conta tra le esecuzioni dei flussi di lavoro del tuo piano. |

Un blocco che prende la sua uscita **Errore** — un blocco API che ha ricevuto un 4xx, ad esempio — fa fallire l'esecuzione solo quando a **Errore** non è collegato nulla. Se lì sono collegati dei blocchi, vengono eseguiti, e l'esecuzione può comunque terminare come **Eseguito**. Se non è collegato nulla, il resto dell'esecuzione continua, poi termina come **Errore**, e l'ultima riga del suo **Full Log** nomina il blocco. In ogni caso il passaggio stesso viene disegnato in rosso, così lo trovi.

## Leggere un'esecuzione

Fai clic su **Visualizza log** su un'esecuzione per aprirla. La vista **Esecuzione del flusso di lavoro** ha due schede, **Passaggi** e **Full Log**.

### La scheda Passaggi

Il percorso seguito dall'esecuzione, una scheda numerata per blocco, nell'ordine in cui sono stati eseguiti. Senza aprire nulla, ogni scheda mostra:

- Il titolo e l'ID del blocco, se è **Riuscito** o **Non riuscito**, e quanto ha impiegato.
- Quale uscita ha preso, con il nome che ha sulla tela, e dove ha portato: il numero e il nome del passaggio successivo, oppure una nota che dice che non c'è nulla di collegato, quindi l'esecuzione o quel ramo è finito lì. Un passaggio a cui ha portato ma che non è mai stato eseguito dice **(did not run)**. L'uscita Error è disegnata in rosso; Yes e No indicano semplicemente la strada presa dall'esecuzione. Passa sopra il nome dell'uscita per sapere cosa significa.
- L'errore del passaggio, se non è riuscito, e qualsiasi avviso su di esso — ad esempio un riferimento `{{…}}` che non si è risolto in nulla.

Apri una scheda per due blocchi di dettaglio:

| Blocco       | Cosa mostra                                                                                                                                                                                                     |
| ------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Ricevuti** | Le impostazioni che il blocco ha ricevuto, per nome e nell'ordine del suo elenco di impostazioni, dopo che tutte le variabili sono state compilate. Un'impostazione che fa riferimento a un altro passaggio o a una variabile mostra il riferimento accanto al valore che è diventato, e **Did not resolve** quando non è diventato nulla. |
| **Returned** | Ciò che ha prodotto, con l'ID di ogni valore (l'ultima parte di un riferimento `returnValues`). Liste e oggetti sono mostrati con il rientro.                                                                   |

I passaggi non riusciti, i passaggi con un avviso e l'unico passaggio di un'esecuzione partono aperti. Il contatore della scheda **Passaggi** diventa rosso quando qualcosa non è riuscito e ambra quando un passaggio ha un avviso.

Alcune esecuzioni si leggono in modo diverso:

- **Un'esecuzione di prova.** Un'esecuzione che qualcuno ha avviato con **Esegui flusso di lavoro** o **Run just this step** mentre il flusso di lavoro era disattivato dice **Esecuzione di prova** in cima, con chi l'ha avviata, ed entrambi gli elenchi delle esecuzioni la contrassegnano come **Esecuzione di prova** accanto al suo stato. I suoi blocchi sono stati eseguiti davvero; solo il trigger del flusso di lavoro era in pausa. Filtra per **Esecuzione di prova** per elencare solo le esecuzioni di prova, o solo le altre.
- **Una prova di un solo passaggio.** Un'esecuzione avviata con **Run just this step** dice **Only this step ran** in cima. I passaggi precedenti non sono stati eseguiti, quindi i valori che legge da essi mancano (aspettati un avviso **Did not resolve** per quelli), e i passaggi successivi dicono **(not run in this test)**. Usa **Esegui flusso di lavoro** per provare tutto il percorso.
- **Un'esecuzione fermata tra due passaggi.** Se l'esecuzione si è fermata per un motivo che nessun passaggio spiega — ha esaurito il tempo tra due passaggi, o è fallita prima del primo passaggio —, il percorso termina con **The run stopped here** e il motivo.
- **Un'esecuzione in pausa.** Un'esecuzione che attende su un blocco **Pausa** termina con **Sleeping** e l'ora in cui riprenderà da sola; i passaggi dopo lo Sleep dicono **(not run yet)**.

L'ID sotto il titolo di ogni passaggio è esattamente ciò che va in un riferimento `{{local.components.<id>.returnValues.…}}`, il che rende questo il modo più rapido per scrivere bene un riferimento.

I valori mostrati sono quelli che il blocco ha ricevuto, dopo la compilazione delle variabili e prima che il blocco ne facesse qualcosa, con due eccezioni: i segreti e i campi che il blocco contrassegna come sensibili sono nascosti, e un valore più lungo di 4.000 caratteri viene accorciato con "… (truncated)". Un'esecuzione conserva i suoi ultimi 100 passaggi; un'esecuzione lunga o ripresa spesso mostra una nota ambra dove i più vecchi sono stati scartati. Le esecuzioni registrate prima che venissero conservati i nomi delle uscite mostrano l'uscita con il suo ID, senza dove ha portato.

Un valore che un blocco contrassegna come sensibile, come le immagini che restituisce **Ottieni i file dal Markdown**, resta nascosto in ogni blocco successivo, anche dopo una **Pausa**. Un blocco successivo a cui viene passato lo mostra nascosto in ciò che ha ricevuto e in ciò che ha restituito, e il suo testo viene nascosto ovunque compaia in ciò che l'esecuzione registra: un messaggio che lo include o un errore che lo cita. Le parti brevi che dicono che cosa è stato passato, come il nome o il tipo di un file, restano visibili. I blocchi stessi ricevono comunque il valore reale.

### La scheda Full Log

Il log grezzo, riga per riga, scritto dall'esecutore, compreso ciò che i blocchi hanno registrato da soli, come il valore di un blocco **Log** o il `console.log` di uno script. Usalo quando la scheda Passaggi non spiega l'errore.

Ogni valore che il log scrive, che sia ciò che un blocco ha ricevuto, ciò che ha restituito o ciò che ha registrato, viene tagliato ai suoi primi 65.536 caratteri e termina con quanti ne sono stati esclusi, come `… (10,420,113 more characters left out)`. I valori ricevuti e quelli restituiti da un blocco vengono tagliati ciascuno per conto proprio, così un valore lungo non nasconde gli altri. I segreti e i valori sensibili vengono nascosti prima che un valore sia tagliato, quindi uno che il taglio dividerebbe resta comunque nascosto per intero.

## Copiare e scaricare un'esecuzione

In cima alla vista **Esecuzione del flusso di lavoro**, accanto al pulsante di chiusura, **Copia log** mette l'intero **Full Log** negli appunti, pronto da incollare in una chat o in un ticket. **Scarica** salva l'esecuzione come file:

| Download                                | Cosa ottieni                                                                                                                                                                                                                           |
| --------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Scarica log**                         | Un file `.txt` con il log come l'ha scritto l'esecutore, sotto una breve intestazione: il nome e l'ID del flusso di lavoro, l'ID dell'esecuzione, il suo stato e quando è stata programmata, avviata e completata. Di un log molto lungo restano l'inizio e la fine, con in mezzo una nota su quanto è stato omesso: vedi `WORKFLOW_MAX_LOG_CHARS` nel [riferimento delle impostazioni](/docs/self-hosted/settings-reference). |
| **Scarica l'esecuzione come JSON**      | Un file `.json` con le stesse informazioni come dati, i passaggi mostrati dalla scheda **Passaggi** (ciò che ognuno ha ricevuto e restituito, e quale uscita ha preso) e il log come elenco di righe. I passaggi hanno la stessa forma in cui l'API restituisce lo `stepTrace` di un'esecuzione e, come nella scheda **Passaggi**, sono gli ultimi 100 dell'esecuzione. Il log è lo stesso che dà **Scarica log**. |

Gli stessi due download si trovano nel menu **⋯** di ogni esecuzione in entrambi gli elenchi delle esecuzioni, così puoi salvare un'esecuzione senza aprirla. Un'esecuzione avviata dal **Costruttore** si può copiare o scaricare mentre è ancora in corso; ottieni ciò che ha registrato fino a quel momento.

I file prendono il nome dal flusso di lavoro, dall'esecuzione e dall'ora di inizio, in UTC, così una cartella di file si ordina per flussi di lavoro e poi per ora: `nightly-sync-run-<run id>-2026-09-30T10-00-01.txt`.

Un download non contiene nulla che tu non possa già leggere nell'esecuzione. I segreti e i campi che un blocco contrassegna come sensibili vengono nascosti quando l'esecuzione viene registrata, quindi sono nascosti anche nel file, e chiunque possa aprire un'esecuzione può scaricarla.

## Sapere quando un flusso di lavoro va in errore

Quando un flusso di lavoro inizia ad andare in errore, i suoi proprietari ricevono un'email con il motivo e un link alle sue esecuzioni. Vengono avvisati una volta, non a ogni esecuzione non riuscita, e un'altra volta quando torna a funzionare: un'esecuzione è andata bene e nessuna è fallita per un'ora. Un flusso di lavoro senza proprietari avvisa i Proprietari del progetto. Per essere avvisato su un altro canale, o per niente, cambia **Flusso di lavoro in errore** nelle tue [impostazioni di notifica](/docs/notifications/notification-settings).

Finché va in errore, il flusso di lavoro riporta **In errore** accanto ad **Abilitato** in **Flussi di lavoro**, e la sua pagina dice da quando.

Un'esecuzione che qualcuno ha avviato a mano, anche di prova, non avvisa nessuno che è fallita: chi l'ha avviata lo vede.

In un'installazione tua, le metriche di OneUptime stesso possono dire quale flusso di lavoro è fallito, per un avviso al di fuori di OneUptime: vedi [Le impostazioni](/docs/self-hosted/monitor-oneuptime#le-impostazioni).

## Risoluzione dei problemi

:::details Il mio flusso di lavoro non è partito
1. Assicurati che il flusso di lavoro sia **Abilitato**: l'interruttore si trova in cima al suo **Costruttore**, che lo segnala sopra la tela quando il flusso di lavoro è disattivato. I nuovi flussi di lavoro partono disabilitati, e mentre un flusso di lavoro è disattivato il suo trigger non lo avvia: lo fanno solo **Esegui flusso di lavoro** e **Run just this step**, come esecuzioni di prova. Una chiamata webhook verso di esso riceve HTTP 400 con un messaggio che spiega come attivarlo.
2. Per un trigger di evento OneUptime, verifica che l'evento sia davvero avvenuto: apri il record e controlla la sua cronologia. Un trigger **On Update** con **Campi da osservare** scatta solo quando cambia uno di quei campi.
3. Per un trigger webhook, verifica che l'altro sistema invii all'URL giusto. La maggior parte degli strumenti registra quando invia un webhook: controlla lì.
4. Per un trigger pianificato, verifica che l'espressione cron corrisponda all'ora che ti aspetti. Le pianificazioni girano in UTC.

Se l'esecuzione compare, con lo stato **Esecuzione oltre il piano attuale**, il progetto ha esaurito le esecuzioni dei flussi di lavoro degli ultimi 30 giorni, oppure l'abbonamento non è pagato. Il log dell'esecuzione indica il conteggio e il limite del tuo piano. Questo vale solo per OneUptime Cloud.
:::

:::details Un blocco successivo non è mai stato eseguito
Un blocco che non viene eseguito è di solito un problema di collegamento. Apri il **Costruttore** e verifica:

- L'uscita del blocco precedente è collegata all'ingresso di questo blocco?
- Il blocco precedente ha preso un'uscita diversa da quella che ti aspettavi — **Errore** invece di **Successo**, o **No** invece di **Sì**? La scheda **Passaggi** dice quale uscita ha preso e dove ha portato, oppure che non c'è nulla di collegato.
:::

:::details Un valore è arrivato vuoto, o come testo {{…}}
Apri l'esecuzione e guarda il passaggio. Un riferimento che non si è risolto viene segnalato sul passaggio stesso come avviso, e la sua impostazione nel blocco **Ricevuti** è contrassegnata come **Did not resolve**.

- Se vedi il testo letterale `{{local.components.…}}`, il riferimento non si è risolto. Di solito è un errore di battitura nell'ID del componente o nell'ID del valore di ritorno: ricorda che è l'**Identifier** del blocco, non il nome visualizzato su di esso. Controlla anche come è scritto `local.components`: `{{local.componets.api-get-1.returnValues.response-body}}` viene inviato come testo letterale e l'esecuzione riporta comunque **Eseguito**. Se l'esecuzione era una prova con **Run just this step**, il blocco precedente non è stato eseguito affatto: esegui invece l'intero flusso di lavoro.
- Se vedi **Empty text**, o un vuoto in un messaggio, il blocco precedente è stato eseguito ma non ha nulla in quel campo. O il record non vi contiene alcun valore, cosa che la scheda **Full Log** annota su una riga a parte, o il blocco non trasmette il campo, cosa di cui il passaggio avvisa.

Lo stesso avviso si trova nella scheda **Full Log**, su una riga che inizia con `Warning:`.
:::

:::details Funziona quando lo eseguo a mano, ma non dal trigger
Apri il **Costruttore**, fai clic su **Esegui flusso di lavoro** e compila i campi del trigger con valori simili a quelli che invia il trigger reale. Poi confronta i valori **Ricevuti** di quell'esecuzione con quelli dell'esecuzione reale, uno accanto all'altro. La differenza sta di solito nel nome o nel tipo di un solo campo.
:::

## Rieseguire un flusso di lavoro

Non c'è un pulsante «riprova questa esecuzione». Le vecchie esecuzioni non vengono mai rieseguite automaticamente, perché i loro effetti collaterali — messaggi Slack, chiamate API, ticket — potrebbero non essere sicuri da ripetere. Per rifare il lavoro, correggi il flusso di lavoro e lascia che lo avvii il prossimo trigger reale, oppure apri il **Costruttore** e fai clic su **Esegui flusso di lavoro** con gli stessi valori.

## Per quanto tempo vengono conservate le esecuzioni?

Su OneUptime Cloud le esecuzioni vengono conservate per **30 giorni** e poi eliminate: per questo entrambi gli elenchi delle esecuzioni dicono di coprire gli ultimi 30 giorni. Un'installazione self-hosted conserva le esecuzioni per 90 giorni, o per il tempo che il suo amministratore imposta per i log di esecuzione nell'Admin Dashboard, e un'esecuzione ancora pianificata, in corso o in attesa viene conservata a prescindere da quanto sia vecchia. Se un flusso di lavoro viene eseguito molto spesso e riempie la cronologia, disattivalo o eliminalo.

Le esecuzioni registrate prima dell'introduzione del tracciamento dei passaggi non hanno contenuto in **Passaggi** e mostrano solo il loro **Full Log**.

## Prossimi passi

:::cards
- [Configurazione e sicurezza](/docs/workflows/configuration): Limiti di tempo, limiti di piano e cosa viene nascosto nei log.
- [Variabili](/docs/workflows/variables): La sintassi dei riferimenti usata dai tuoi blocchi.
- [Componenti](/docs/workflows/components): Cosa restituisce ogni blocco e quando prende ciascuna uscita.
:::
