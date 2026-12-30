# Creare un flusso di lavoro

Un flusso di lavoro si costruisce nel suo **Costruttore**: una tela su cui aggiungi blocchi, li colleghi e compili le loro impostazioni. Questa pagina spiega come creare un flusso di lavoro, [aggiungere blocchi](#aggiungere-blocchi), [collegarli](#collegare-i-blocchi) e [configurarli](#configurare-un-blocco), [passare valori dall'uno all'altro](#usare-i-valori-dei-blocchi-precedenti) e [attivare il flusso di lavoro](#attivarlo).

Per creare un flusso di lavoro, apri **Flussi di lavoro** e fai clic su **Crea flusso di lavoro**. La finestra **Crea un flusso di lavoro** ti chiede prima come vuoi iniziare, poi un nome. Un modello che ha bisogno di impostazioni proprie, come un URL di webhook di Slack, te le chiede in un passaggio in più e le salva come variabili del flusso di lavoro, così puoi cambiarle in seguito senza modificare il flusso di lavoro. Un modello che chiama delle persone chiede in quel passaggio anche chi chiamare, scegliendo tra gli utenti, i team, le pianificazioni di reperibilità o le policy di reperibilità del tuo progetto.

Scegli come iniziare:

- **Parti da zero**, in cima alla finestra, ti dà una tela vuota. La maggior parte dei flussi di lavoro inizia da qui.
- **Oppure parti da un modello** elenca alcuni modelli **Consigliati**. Per gli altri, scegli una categoria accanto alla casella di ricerca, come **Incidenti**, **Monitor** o **Jira**, oppure **Tutti i modelli**, oppure scrivi in **Cerca modelli…**. Ogni parola che scrivi deve corrispondere.

Fai clic su un modello per vedere cosa fa: il suo trigger, i blocchi che lo compongono e le impostazioni che ti chiederà. Poi fai clic su **Usa questo modello**, oppure fai doppio clic sul modello. Nella casella di ricerca, i tasti freccia scelgono un modello e **Enter** lo usa. `/` ti riporta alla casella di ricerca.

I flussi di lavoro vengono creati disattivati, quindi il loro trigger non li avvia finché non li attivi. Un nuovo flusso di lavoro si apre nel **Costruttore**, la tela su cui lo progetti.

Puoi anche descrivere un flusso di lavoro ad Ask AI e lasciare che lo crei per te. Trova il trigger e i passaggi, li configura e li collega, e ti chiede di approvare il flusso di lavoro prima di salvarlo. Un nuovo flusso di lavoro parte disattivato: leggilo nel Builder, compila password, token o URL di webhook che ti ha lasciato, perché Ask AI non li chiede mai nella conversazione, e poi attivalo tu. Ask AI può modificare un flusso di lavoro allo stesso modo. Dalla pagina di un flusso di lavoro, "questo flusso di lavoro" indica quello. Salva a tuo nome, quindi può fare solo ciò che puoi fare nel Builder, e il Builder mostra le modifiche appena vengono salvate. Se il flusso di lavoro viene salvato mentre una modifica di Ask AI attende la tua approvazione, da te nel Builder o da qualcun altro, approvarla mantiene ciò che è stato salvato. Quando le due modifiche riguardano passaggi diversi, Ask AI fa la sua modifica sopra ciò che è stato salvato, e lo dice. Quando toccano lo stesso passaggio, non viene cambiato nulla: Ask AI dice che il flusso di lavoro è cambiato e propone di nuovo la sua modifica sul flusso di lavoro com'è ora. Ask AI scrive una modifica a partire dal flusso di lavoro com'era l'ultima volta che l'ha letto. Se il flusso di lavoro è stato salvato dopo, e la modifica annullerebbe parte di ciò che è stato salvato, la scheda lo dice prima che tu la approvi e nomina i passaggi, per esempio "Questa modifica annulla ciò che è stato salvato dopo che l'IA ha letto il flusso di lavoro: Send Message to Slack." Per mantenere ciò che è stato salvato, salta la modifica e chiedi ad Ask AI di rileggere il flusso di lavoro. Spostare le schede non conta mai, e nemmeno un'impostazione cambiata in un passaggio che la modifica di Ask AI lascia com'è. Se Ask AI non ha mai letto i passaggi del flusso di lavoro, la scheda dice anche questo. In Esecuzione automatica, dove nessuno approva le azioni, Ask AI non fa una modifica del genere: rilegge il flusso di lavoro e fa la sua modifica sul flusso di lavoro com'è ora.

## La tela

Un flusso di lavoro creato da zero si apre con un unico blocco tratteggiato con la scritta **Scegli cosa avvia questo flusso di lavoro**. Quel blocco è il punto di partenza: fai clic su di esso per scegliere un trigger. Un flusso di lavoro creato da un modello si apre con i suoi blocchi già al loro posto.

Ogni flusso di lavoro ha esattamente un **trigger** in cima. Tutto il resto è un **componente** che fa qualcosa. Per cambiare il trigger, eliminalo: il segnaposto tratteggiato torna al suo posto, e facendo clic su di esso puoi sceglierne un altro. Eliminando un blocco si eliminano anche le sue linee, quindi ricollega il nuovo trigger al primo blocco.

Le modifiche vengono salvate automaticamente, un attimo dopo che le hai fatte. Una pillola nella barra degli strumenti lo segnala: **Salvataggio…** mentre la modifica è in corso, poi **Salvato**. Se una modifica non è stata salvata, la pillola mostra **Impossibile salvare**, con il motivo quando ci passi sopra con il mouse, e **Riprova** accanto. Nel frattempo le tue modifiche restano sulla tela, e la prossima modifica che fai riprova a salvare. Se lasci la pagina prima che una modifica sia salvata, ti viene chiesta prima una conferma. La tela non ha un pulsante di salvataggio né un passaggio di pubblicazione separato. Anche un errore viene salvato, quindi il Costruttore conserva ogni modifica, così puoi annullarla: vedi [Annullare, ripetere e cronologia delle versioni](#annullare-ripetere-e-cronologia-delle-versioni).

Due persone possono avere aperto lo stesso flusso di lavoro. Se qualcun altro lo salva dopo che l'hai aperto, in un altro Costruttore o tramite l'API, il Costruttore non salva la tua modifica sopra la sua: la pillola mostra **Non salvata** e una finestra elenca cosa hanno modificato. **Mostra le loro modifiche** mette la loro versione sulla tela e **Annulla** riporta la tua. **Tieni la mia** salva la tua versione, e la loro resta nella cronologia delle versioni. Non si perde nulla, qualunque cosa tu scelga.

## Aggiungere blocchi

| Per aggiungere         | Fai clic su                                                    | Pannello che si apre          |
| ---------------------- | -------------------------------------------------------------- | ----------------------------- |
| Il trigger             | Il blocco segnaposto tratteggiato, oppure **Aggiungi trigger** nella barra degli strumenti | **Aggiungi trigger**          |
| Qualsiasi altro blocco | **Aggiungi componente**, nella barra degli strumenti sopra la tela | **Aggiungi componente**   |

Il pulsante della barra degli strumenti mostra **Aggiungi trigger** finché il flusso di lavoro non ha un trigger, e **Aggiungi componente** appena ne ha uno.

Entrambi i pannelli si aprono sui blocchi che usano la maggior parte dei flussi di lavoro, sotto **Popolari**, seguiti dagli altri blocchi integrati. Sotto **Risorse OneUptime**, fai clic su una risorsa come **Incidente** per vedere cosa puoi farci; **Sfoglia tutte le risorse** le elenca tutte. Oppure cerca: scrivi qualche parola, come `create incident`, e la corrispondenza più vicina compare per prima. Premi `/` per passare alla casella di ricerca, i tasti freccia per scorrere i risultati e **Enter** per aggiungere il blocco evidenziato. Facendo clic su un blocco lo aggiungi.

Un nuovo blocco compare sotto il blocco più in basso della tela, e un nuovo trigger prende il posto del blocco tratteggiato in cima. Il nuovo blocco resta selezionato e, se finisce fuori dalla vista, la tela scorre quel tanto che basta per mostrarlo. Le sue impostazioni non si aprono da sole: fai clic sul blocco quando sei pronto a configurarlo. Finché le sue impostazioni obbligatorie non sono compilate, mostra **Click to set up**.

Trascina i blocchi dove vuoi; la tela li allinea a una griglia mentre li sposti. Le posizioni dei blocchi vengono salvate, così la persona successiva vede la stessa disposizione che hai lasciato.

## Cosa c'è su un blocco

| Campo                                | Cosa fa                                                                                                                                                                                                                                                                                                       |
| ------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Identifier** (sotto **ID**)        | L'ID breve mostrato sul blocco, come `log-1`. È il modo in cui gli altri blocchi fanno riferimento a questo, quindi rinominarlo rompe ogni riferimento `{{local.components.…}}` che punta a esso. L'intestazione del blocco è il nome proprio del componente e non si può cambiare.                                 |
| **Impostazioni**                     | Ciò di cui il blocco ha bisogno per fare il suo lavoro: un URL, un canale Slack, il corpo di un messaggio. I campi facoltativi sono contrassegnati con **(Facoltativo)**; tutto il resto è obbligatorio. Un interruttore acceso/spento non ha né l'uno né l'altro, perché ha sempre un valore. Le impostazioni meno usate sono raccolte sotto **Altri campi**, la cui intestazione le nomina e mostra quelle impostate. |
| **Input**                            | Il punto sul bordo superiore, dove arrivano le linee dai blocchi precedenti. I trigger non ne hanno: prima di loro non viene eseguito nulla.                                                                                                                                                                  |
| **Output**                          | I punti lungo il bordo inferiore, etichettati appena sopra, da cui partono le linee verso i blocchi successivi. Molti blocchi hanno uscite **Successo** ed **Errore** separate, così puoi gestire entrambi i casi.                                                                                               |

## Collegare i blocchi

Trascina da un punto sul fondo di un blocco fino al punto in cima al blocco successivo. La linea che tracci decide cosa viene eseguito dopo.

- Se colleghi da **Successo**, il blocco successivo viene eseguito solo se quello precedente ha funzionato.
- Se colleghi da **Errore**, il blocco successivo viene eseguito solo se quello precedente non è riuscito.
- Se non colleghi un'uscita, quel percorso semplicemente si ferma.

```mermaid title="Solo l'uscita presa da un blocco porta da qualche parte"
flowchart TB
    hook["Webhook"] -->|"Uscita"| check{"Se / Altrimenti"}
    check -->|"Sì"| post["Chiamata API POST (JSON)"]
    check -->|"No"| ends(["Niente collegato, quindi<br/>l'esecuzione finisce"])
    post -->|"Successo"| slack["Invia messaggio a Slack"]
    post -->|"Errore"| log["Log"]
```

Puoi collegare un'uscita a più blocchi. Vengono eseguiti tutti, ma uno dopo l'altro, in un'unica coda, non in parallelo. Non contare sull'ordine tra i rami, né sul fatto che si sovrappongano nel tempo.

Ogni blocco viene eseguito al massimo una volta per esecuzione. Una linea che porta a un blocco già eseguito — risalendo la tela, o da un secondo ramo dopo che il primo lo ha raggiunto — ferma l'esecuzione con un errore, così un flusso di lavoro non può andare in loop.

## Configurare un blocco

Fai clic su un blocco per aprire le sue impostazioni in una finestra, oppure raggiungilo con **Tab** e premi **Enter**. Compila le impostazioni e fai clic su **Salva**.

Ogni impostazione ha il campo di cui ha bisogno il suo valore:

| L'impostazione contiene                          | Ottieni                                                                        |
| ------------------------------------------------ | ------------------------------------------------------------------------------ |
| Parole: un messaggio, un prompt, un valore da registrare | Una casella che cresce mentre scrivi. **Enter** inizia una nuova riga.  |
| Un valore breve: un URL, un ID, un oggetto       | Una sola riga.                                                                 |
| Codice o HTML                                    | Un editor di codice.                                                           |
| JSON                                             | Un editor JSON.                                                                |
| Acceso o spento                                  | Un interruttore con il suo nome accanto. Fai clic sull'interruttore o sul nome per cambiarlo. |

La finestra si apre su ciò per cui con ogni probabilità sei venuto. Per un trigger **Webhook** è il suo URL, con un pulsante **Copia URL**, i metodi che accetta e una richiesta di esempio. Per un trigger **Manuale** è il modo in cui il flusso di lavoro viene avviato. Ogni altro blocco si apre sulle sue impostazioni. Un blocco senza impostazioni non ha affatto una sezione **Impostazioni**.

Più in basso, dall'alto verso il basso:

- **ID**, **Input** e **Output**, uno accanto all'altro: l'identificatore del blocco, da dove lo si raggiunge e cosa viene eseguito dopo di lui.
- **Returns** — i dati che questo blocco passa ai passaggi successivi. Ogni valore mostra il riferimento esatto che lo legge, con un pulsante per copiarlo.
- **How to use** — cosa fa il blocco in una frase, i passaggi per configurarlo, un esempio da copiare e gli errori più comuni. L'esempio è costruito dal tuo flusso di lavoro: usa l'ID di questo blocco, e i valori del trigger dove inserisce dati in un messaggio. **Scopri di più** apre la spiegazione più lunga, e i link portano alla guida completa. Ogni blocco ne ha una, e il pulsante **How to use** in cima alla finestra ci salta direttamente.

Il piè di pagina contiene:

- **Elimina** — rimuove questo blocco. Prima chiede conferma e nomina il blocco per tipo e identificatore, come **Send Email (send-email-2)**, così sai quale di più blocchi uguali se ne va.
- **Run just this step** — esegue solo questo blocco, senza il resto del flusso di lavoro. I valori che avrebbe letto da altri passaggi arrivano vuoti, e tutto ciò che invia, scrive o elimina avviene davvero. Salta ogni condizione prima del blocco, quindi possono usarlo solo le persone che possono modificare il flusso di lavoro.

### Usare i valori dei blocchi precedenti

La maggior parte delle impostazioni può usare un valore di un blocco precedente o una variabile: è così che i dati passano da un blocco all'altro. Ognuna di queste impostazioni ha un pulsante **{ }** alla fine. Apre un elenco dei valori che puoi usare: ogni blocco precedente con il suo nome, con ogni valore che restituisce — come si chiama, cosa contiene e il suo tipo —, poi le variabili del tuo flusso di lavoro e quelle globali. Cerca nell'elenco, scegline uno con il mouse o con i tasti freccia e **Enter**, e il valore finisce dove si trova il cursore.

Nell'impostazione, un valore compare come un chip, ad esempio **Webhook › Request Body**. Passaci sopra con il mouse per vedere il riferimento che rappresenta, `{{local.components.webhook-1.returnValues.request-body}}`, che è ciò che viene salvato. Il cursore salta un chip in un colpo solo, **Backspace** lo rimuove per intero e copiarlo copia il riferimento. Se conosci la sintassi, scrivi invece `{{`: lo stesso elenco si apre sotto l'impostazione e si restringe mentre scrivi.

- **I valori che esistono vengono per primi, e gli altri sono elencati a parte.** Vengono offerti il trigger e i blocchi eseguiti prima di questo. Un blocco eseguito prima di questo solo in alcune esecuzioni — dopo un'uscita di un **Se / Altrimenti**, per esempio — lo dice, perché qui i suoi valori possono essere vuoti. Un blocco eseguito dopo, o su un ramo che non porta qui, è elencato alla fine, ripiegato e in grigio, con il motivo, e i suoi valori non si possono scegliere. Finché un blocco non è collegato, vengono elencati solo i valori del trigger, e l'elenco lo dice.
- **Un record si apre sui suoi campi.** Un blocco Find One o On Create restituisce un record intero. Sceglilo per vederne i campi: prima quelli che il blocco trasmette, indicati dal suo **Campi da passare**, poi, a parte, quelli che non trasmette, che qui sono vuoti. Un valore JSON o un insieme di header si apre su una casella in cui scrivi un percorso, come `title` o `alerts[0].status`.
- **Una volta che un blocco è stato eseguito, l'elenco sa cosa c'è nei suoi valori.** Ogni valore dice cosa conteneva nell'ultima esecuzione — `"production"` o `3 fields` —, e un valore JSON o un insieme di header si apre sui campi che aveva, ognuno con il suo contenuto. Così, dal **Corpo della Richiesta** di un Webhook scegli **incident.title** invece di scrivere un percorso. Anche la ricerca trova questi campi: scrivi `title`, oppure `{{` e l'inizio di un percorso. Anche i campi di un record mostrano cosa contenevano. I campi vengono dall'ultima esecuzione, quindi uno che una richiesta successiva omette è vuoto in quell'esecuzione. Un valore che sembra un segreto, come un header `Authorization`, un token o una password, viene elencato senza il suo contenuto.
- **Un Webhook che non ha ancora ricevuto richieste lo dice** in cima ai suoi valori, con **Copia richiesta di prova**: un comando `curl` che invia `{"message": "Hello"}` all'URL del webhook del flusso di lavoro. Eseguilo in un terminale mentre l'elenco è aperto: i campi della richiesta compaiono non appena termina l'esecuzione che avvia, di solito in pochi secondi. Solo chi può vedere l'URL del webhook ha il pulsante. Finché il flusso di lavoro è disattivato, il suo URL respinge le richieste, quindi l'elenco offre invece **Prova con «Esegui flusso di lavoro»**: i campi della richiesta che invii da lì compaiono allo stesso modo. Un trigger Email in arrivo che non ha ancora ricevuto email lo dice nello stesso punto; invia un'email al suo indirizzo, e i suoi header e allegati compaiono allo stesso modo.
- **Gli editor di codice hanno Insert value nella barra degli strumenti.** In JSON aggiunge le virgolette di cui un valore ha bisogno all'interno di un documento. **Esegui JavaScript personalizzato** legge i valori tramite i suoi **Argomenti**, quindi il suo codice non ha un selettore.
- **Numeri, password, interruttori e date mantengono il loro controllo,** con **{ }** accanto. Un valore scelto sostituisce il controllo, e **abc** torna alla digitazione.

Un chip diventa ambra quando ciò che legge non c'è: un blocco rinominato o eliminato, un valore che il blocco non restituisce, un blocco eseguito dopo, un campo di un record che il suo blocco non trasmette o una variabile che non esiste. Il suo tooltip dice quale. Vedi [Variabili](/docs/workflows/variables) per la sintassi dei riferimenti.

## Controlli durante la costruzione

Il Costruttore controlla l'intero grafo ogni volta che lo modifichi e riporta ciò che trova in una pillola nella barra degli strumenti. Fai clic sulla pillola per aprire **Problemi di questo flusso di lavoro**, che elenca ogni problema e ti porta al blocco responsabile. Sulla tela, un blocco le cui impostazioni obbligatorie sono ancora vuote mostra **Click to set up**, e un blocco con qualsiasi altro problema porta un badge nell'angolo: rosso per un errore, ambra per un avviso. Passa sopra il badge per leggere cosa non va.

Intercetta gli errori che altrimenti resterebbero invisibili finché un'esecuzione non va storta:

- un flusso di lavoro senza trigger;
- due blocchi con lo stesso ID, o un ID che contiene un punto;
- un blocco a cui non è collegato nulla;
- un'impostazione obbligatoria lasciata vuota;
- JSON malformato;
- spazi dentro `{{ }}`;
- riferimenti a un passaggio o a un valore di ritorno che non esiste.

C'è una cosa che non può controllare: se il nome di una variabile esiste. Le impostazioni di un blocco invece possono: un riferimento a una variabile che non esiste compare lì come chip ambra. Ovunque altrove, una variabile rinominata si nota solo nel log dell'esecuzione.

## Il tuo primo flusso di lavoro

Il modo più rapido per prendere confidenza con la tela è un flusso di lavoro di due blocchi che avvii a mano:

:::steps
1. Fai clic sul blocco segnaposto tratteggiato, poi su **Manuale** nel pannello **Aggiungi trigger**.
2. Fai clic su **Aggiungi componente**, poi su **Log** sotto **Popolari**. Il nuovo blocco compare sotto il trigger. Collega il punto **Esegui** del trigger al punto di ingresso del blocco Log, più in basso.
3. Fai clic sul blocco Log, che mostra **Click to set up**, e scrivi `Hello from ` nel suo **Valore**. Fai clic su **{ }**, poi su **JSON** sotto **Manuale**. L'impostazione mostra **Manual › JSON** e salva `{{local.components.manual-1.returnValues.value}}`. `manual-1` è l'**Identifier** del trigger, mostrato sul blocco del trigger. Fai clic su **Salva**.
4. Di nuovo nel **Costruttore**, fai clic su **Esegui flusso di lavoro**, metti `{ "name": "Ada" }` nel campo **JSON**, fai clic su **Esegui manualmente il flusso di lavoro** e conferma con **Esegui**. Il flusso di lavoro è ancora disattivato, e non serve che sia attivo: un'esecuzione che avvii tu stesso è un'**Esecuzione di prova**.
5. Si apre da solo un pannello **Esecuzione del flusso di lavoro** che segue l'esecuzione. In cima dice **Esecuzione di prova**, e il log mostra `Value:` seguito da `Hello from` e dal JSON che hai scritto.
:::

Questo ciclo — aggiungere, collegare, configurare, eseguire, leggere il log — è il modo in cui costruirai ogni flusso di lavoro.

> [!TIP]
> Il JSON scritto in **Esegui flusso di lavoro** arriva al trigger Manual come JSON. Per leggerne un campo, come `name`, aggiungi il nome del campo al riferimento: `{{local.components.manual-1.returnValues.value.name}}`. Dopo che il flusso di lavoro è stato eseguito, anche il selettore dei valori elenca i campi: apri **JSON** sotto **Manuale**.

## Attivarlo

I nuovi flussi di lavoro partono disabilitati, come ogni flusso di lavoro che duplichi o importi. Da disattivato, il trigger del flusso di lavoro è in pausa, quindi niente lo avvia da solo, ma puoi comunque provarlo. Finché un flusso di lavoro è disattivato, il Costruttore lo segnala sopra la tela, con un pulsante **Attiva flusso di lavoro**.

L'interruttore **Abilitato** si trova in cima al **Costruttore**, accanto a **Aggiungi componente** e **Esegui flusso di lavoro**. Si trova anche nella pagina **Panoramica** del flusso di lavoro, la cui scheda **Dettagli del flusso di lavoro** mostra lo stato attuale con una pillola verde **Abilitato** o grigia **Disabilitato**: fai clic su **Modifica flusso di lavoro** e apri **Altri campi**. Solo le persone che possono modificare il flusso di lavoro possono attivarlo o disattivarlo; gli altri vedono l'interruttore in grigio.

Mentre un flusso di lavoro è disattivato, ciò che lo avvia decide se viene eseguito:

| Avviato da                                                 | Mentre il flusso di lavoro è disattivato                                                                                                                                                          |
| ---------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Il suo trigger: una pianificazione, un evento di OneUptime o un'email | Ignorato.                                                                                                                                                                      |
| **Esegui flusso di lavoro** o **Run just this step**        | Viene eseguito, come **Esecuzione di prova**. I suoi blocchi vengono eseguiti davvero: un messaggio viene davvero inviato e un record viene davvero modificato. L'esecuzione è contrassegnata come **Esecuzione di prova** negli elenchi delle esecuzioni e in cima all'esecuzione, con chi l'ha avviata. |
| Una chiamata al suo URL di webhook                         | Rifiutata con HTTP 400 e "This workflow is turned off, so its trigger can't start it. Turn it on with the Enabled switch at the top of its Builder, then try again."                                      |
| Il blocco **Esegui un altro flusso di lavoro** di un altro flusso di lavoro         | Quel blocco prende il suo percorso **Errore**, e l'errore nomina il flusso di lavoro che ha chiamato. Vale anche in un'esecuzione di prova: un flusso di lavoro che chiama deve essere attivo. |

L'ordine è quindi: costruiscilo, provalo con **Esegui flusso di lavoro** finché è ancora disattivato, leggi il log dell'esecuzione e attiva **Abilitato** quando vuoi che il suo trigger scatti. Per provare un singolo blocco senza eseguire tutto, usa **Run just this step** nelle impostazioni di quel blocco.

Per mettere in pausa un flusso di lavoro senza eliminarlo, disattiva **Abilitato**. Il suo trigger smette di avviare esecuzioni. Un'esecuzione già in corso termina, ma una avviata dal suo trigger e ferma su un blocco **Pausa** viene annullata al risveglio e registrata come errore. Un'esecuzione di prova continua.

## Mettere in ordine

- Trascina i blocchi per spostarli. La disposizione viene salvata.
- Per eliminare una linea, trascina una delle sue estremità fuori dal punto e rilasciala su un'area vuota della tela.
- Per eliminare un blocco, fai clic su di esso e usa **Elimina** in fondo alla sua finestra delle impostazioni. Anche selezionare un blocco o una linea e premere Backspace lo rimuove.
- Non c'è modo di duplicare un singolo blocco. **Duplica: Flusso di lavoro** nella pagina **Impostazioni** del flusso di lavoro copia il flusso di lavoro, con la sua descrizione e le sue etichette. Le variabili, **Esegui come**, il segreto del webhook e i proprietari restano nell'originale. Il nome della copia è già compilato, numerato oltre i flussi di lavoro del progetto ("Nightly Sync" viene copiato come "Nightly Sync 2"), e la copia si apre, disabilitata.
- Impila i blocchi dall'alto verso il basso, così si leggono nella direzione in cui vengono eseguiti: gli ingressi sono sul bordo superiore e le uscite su quello inferiore, quindi il flusso scende in modo naturale.

## Annullare, ripetere e cronologia delle versioni

Ogni modifica che fai sulla tela si può annullare, anche se è stata salvata subito.

- **Annulla** e **Ripeti** si trovano all'inizio della barra degli strumenti. Passa sopra uno dei due per vedere cosa annullerebbe o rifarebbe, e di quale blocco si tratta. Ogni modifica si annulla in un colpo solo: aggiungere, eliminare o spostare un blocco, collegare o scollegare due blocchi e salvare le impostazioni di un blocco. Trascinare un blocco conta come una sola modifica, per quanto lontano lo trascini.
- Funziona anche la tastiera: ⌘Z su un Mac, o Ctrl+Z, annulla, e ⇧⌘Z, Ctrl+Shift+Z o Ctrl+Y ripete. Mentre scrivi in un campo o in un editor di codice, gli stessi tasti annullano invece ciò che hai scritto.
- Un annullamento viene salvato come qualsiasi altra modifica. L'annullamento copre ciò che hai fatto da quando hai aperto il Costruttore; la cronologia delle versioni va più indietro.

**Cronologia versioni**, nella barra degli strumenti, elenca ogni versione salvata del flusso di lavoro, dalla più recente: chi l'ha salvata, quando e cosa ha cambiato, ad esempio `Added "Send Email" (send-email-1)`. Le modifiche che salvi a meno di 10 minuti l'una dall'altra formano un'unica versione, così una versione è un pezzo di lavoro e non ogni singolo clic. Anche le modifiche fatte tramite l'API sono versioni, e ogni modifica fatta da Ask AI è una versione a sé, che dice che Ask AI l'ha fatta per te. Ripristinare la versione precedente annulla esattamente ciò che ha fatto Ask AI. Quando la modifica di Ask AI è stata fatta sopra una modifica che non avevi ancora visto, il Builder le mostra come due passaggi: Annulla ritira solo la modifica di Ask AI, e la modifica salvata prima è il passaggio precedente.

Per tornare a una versione precedente:

:::steps
1. Fai clic su **Cronologia versioni** nella barra degli strumenti.
2. Fai clic su **Anteprima** sulla versione. L'anteprima elenca cosa cambierebbe ripristinandola, e mostra la versione su una tela tutta sua. Fai clic su un blocco di quella tela per leggerne le impostazioni.
3. Fai clic su **Ripristina questa versione**. La versione torna sulla tela e viene salvata subito.
:::

Il ripristino è una modifica come tutte le altre. Viene salvato come una nuova versione che dice quale versione ha ripristinato, così puoi annullarlo, o ripristinare la versione che avevi prima. Chiunque possa aprire il flusso di lavoro può vederne la cronologia; per ripristinare una versione serve il permesso di modificare il flusso di lavoro. Vengono conservate le 100 versioni più recenti di ogni flusso di lavoro.

## Prossimi passi

:::cards
- [Trigger](/docs/workflows/triggers): I cinque modi in cui può partire un flusso di lavoro.
- [Componenti](/docs/workflows/components): Tutti i blocchi che puoi aggiungere, con le loro impostazioni e uscite.
- [Variabili](/docs/workflows/variables): Sposta i dati tra i blocchi e tieni i segreti fuori da essi.
- [Esecuzioni](/docs/workflows/runs-and-logs): Controlla cosa ha fatto ogni esecuzione, passo per passo.
:::
