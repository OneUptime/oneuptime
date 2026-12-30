# Risorse e gruppi della pagina di stato

Una risorsa è una riga della vostra pagina di stato: un monitor o un gruppo di monitor, con un nome che i vostri clienti capiscono, il suo stato attuale e, se volete, il suo tempo di attività e la sua cronologia. I gruppi sono sezioni che contengono risorse, così una pagina con quaranta monitor si legge come «API», «App web» e «Pipeline di dati» invece che come un elenco infinito. Create entrambi in un'unica schermata: aprite una pagina di stato e scegliete **Risorse** nel suo menu laterale.

> [!TIP]
> Prima volta qui? Inizia dalla guida: [Pubblicare una pagina di stato](/docs/guides/status-page).

:::cards
- [Aggiungere un monitor](#aggiungere-un-monitor): Mettere un monitor sulla pagina, con il nome che leggono i visitatori.
- [Gruppi](#gruppi): Dividere la pagina in sezioni e annidarle.
- [Regole dei monitor](#aggiungere-monitor-automaticamente-con-le-regole-dei-monitor): Lasciare che una regola aggiunga per voi ogni monitor corrispondente.
- [Regole dei gruppi di monitor](#aggiungere-gruppi-di-monitor-automaticamente-con-le-regole-dei-gruppi-di-monitor): Lasciare che una regola aggiunga per voi ogni gruppo di monitor corrispondente.
- [Importare gruppi da CSV](#importare-gruppi-da-csv): Costruire una gerarchia profonda in un colpo solo.
:::

I visitatori decidono «è un problema mio o loro?» guardando queste righe, quindi chiamatele come i clienti parlano del vostro prodotto: **Checkout API**, non `prod-checkout-lb-healthcheck-us-east-1`.

## Come uno stato risale la pagina

Ogni riga mostra lo stato attuale del suo monitor. Ogni livello sopra mostra lo stato peggiore di tutto ciò che sta sotto, dove lo stato peggiore è quello con la priorità più alta tra gli stati dei monitor del vostro progetto.

```mermaid title="Come lo stato di un monitor arriva in cima alla pagina"
flowchart TB
    subgraph Rows["Righe delle risorse"]
        direction LR
        M["Monitor:<br/>il suo stato"]
        MG["Gruppo di monitor:<br/>il peggiore dei suoi monitor"]
    end
    Rows --> G["Intestazione del gruppo:<br/>stato peggiore sottostante"]
    G --> P["Gruppo padre:<br/>stato peggiore sottostante"]
    Rows --> O["Banner dello stato generale:<br/>stato peggiore della pagina"]
```

Una risorsa decide più del colore della sua riga:

- **I monitor archiviati non vengono mostrati.** Un monitor archiviato non viene più controllato, quindi il suo ultimo stato è congelato; la pagina omette la sua riga (e lo esclude dallo stato di un gruppo di monitor) invece di mostrare quello stato congelato come se fosse attuale. La riga viene conservata, quindi togliere il monitor dall'archivio la riporta subito.
- **Un monitor con il monitoraggio disattivato mostra Non monitorato.** Niente lo controlla, quindi l'ultimo stato che aveva ora non dice nulla: la sua riga mostra **Non monitorato** in grigio e non conta né per il gruppo sopra di essa né per il banner dello stato complessivo. Le sue barre della cronologia conservano la sua cronologia fino alla disattivazione del suo monitoraggio ed escludono il tempo successivo: un giorno in cui era disattivato indica **Non monitorato**, non assenza di dati, e un giorno in cui lo era in parte dice per quanto tempo. Un gruppo di monitor conta solo i suoi monitor con il monitoraggio attivo, e mostra **Non monitorato** quando è disattivato per tutti; le sue barre e il suo uptime escludono, per ogni monitor, il tempo con il monitoraggio disattivato, e un giorno in cui era disattivato per tutti indica anch'esso **Non monitorato**. Quando niente sulla pagina è monitorato, il banner lo dice. Le barre e la disponibilità escludono allo stesso modo il tempo in cui un incidente dichiarato a mano o un evento di manutenzione ha messo in pausa un monitor senza metterlo in uno stato: il suo stato era solo ciò che aveva visto il suo ultimo controllo, e un giorno che una tale pausa ha escluso indica **In pausa a causa di un incidente** o **In pausa per manutenzione programmata**, non **Non monitorato**. Una pausa dovuta a un incidente o a un evento che ha messo il monitor in uno stato conta come quello stato. Vedete [Monitoraggio mentre un incidente è aperto](/docs/incidents/declaring-incidents#monitoraggio-mentre-un-incidente-è-aperto) e [Cosa influenza un evento](/docs/scheduled-maintenance/index#cosa-influenza-un-evento).
- **Un monitor che niente ha ancora controllato mostra Non ancora monitorato.** Ogni monitor parte in uno stato operativo, quindi finché non torna il suo primo controllo la sua riga mostra **Non ancora monitorato** in grigio invece di quello stato, e non conta né per il gruppo sopra di essa né per il banner dello stato complessivo. Un gruppo di monitor lascia fuori dal suo stato i monitor che niente ha ancora controllato, e mostra **Non ancora monitorato** quando nessuno di essi è stato controllato. Anche le sue barre della cronologia e il suo uptime partono dal primo controllo: un giorno precedente indica assenza di dati, non un giorno in funzione, e una risorsa che niente ha ancora controllato mostra un trattino come uptime ed è esclusa dall'uptime del gruppo sopra di essa e dalla percentuale di uptime complessiva. Uno stato che un incidente o una persona ha impostato prima del primo controllo viene mostrato, e contato nell'uptime, così com'è. Quando niente sulla pagina è stato ancora controllato, il banner lo dice.
- **Le risorse decidono quali incidenti mostra la pagina.** Un incidente compare qui, e gli iscritti della pagina ne vengono informati, quando uno dei monitor dell'incidente è una risorsa della pagina, direttamente o tramite un gruppo di monitor. Mettete lo stesso monitor su più pagine e i suoi incidenti le raggiungono tutte, a meno che un incidente non sia limitato ad alcune di esse. Vedete [Una pagina di stato per pubblico](/docs/status-pages/one-status-page-per-audience).
- **La riga di un gruppo di monitor rappresenta ogni monitor che contiene, anche per gli iscritti.** Su una pagina che lascia scegliere le risorse agli iscritti, chi si iscrive a un gruppo di monitor viene informato di incidenti, eventi di manutenzione e annunci su qualsiasi monitor del gruppo, come se avesse scelto quel monitor. Vedete [Iscritti e annunci](/docs/status-pages/subscribers#lasciare-che-gli-iscritti-scelgano-risorse-e-tipi-di-evento).

## La schermata Risorse

La voce si chiama **Risorse** nei progetti con i gruppi di monitor attivati, e **Monitor** negli altri; è la stessa schermata. I gruppi avevano una pagina propria, e il vecchio indirizzo `/groups` ora apre questa schermata.

La schermata è divisa in due:

| Parte | Cosa contiene |
| ---- | ------------- |
| **Navigatore dei gruppi** (a sinistra) | Tutti i gruppi della pagina, ad albero, con una casella **Cerca gruppi...** sopra e un conteggio sotto, come `3 groups · 12 resources`. Un elenco lungo termina con un pulsante **Show N more of M**. |
| **Inizio della pagina** | La prima riga del navigatore: le risorse senza gruppo, che i visitatori vedono per prime, sopra ogni gruppo. Su una pagina senza gruppi, il riquadro di destra si intitola invece **Tutte le risorse**. |
| **Riquadro delle risorse** (a destra) | Le risorse del gruppo selezionato. La sua intestazione contiene **Modifica gruppo**, il pulsante principale **Aggiungi monitor** e un menu **Altre azioni**. |
| Intestazione della scheda | **Nuovo gruppo** e un menu a tre puntini con **Importa gruppi da CSV** e **Aggiorna**. |

**Gli stati vuoti vi dicono cosa fare.** Un gruppo vuoto mostra **Ancora nessun monitor qui** con **Aggiungi monitor**, **Aggiungi più elementi** e, solo finché la pagina non ha alcun gruppo, **Crea un gruppo**. Una ricerca senza risultati mostra **Nessuna risorsa corrisponde alla ricerca**.

## Aggiungere un monitor

:::steps
### Scegliere dove va la riga

Nel navigatore dei gruppi, selezionate il gruppo a cui appartiene la risorsa, oppure **Inizio della pagina** per una riga senza gruppo.

### Fare clic su Aggiungi monitor

Si apre la finestra di dialogo **Add a monitor to {group}**. È una sola pagina.

### Scegliere il monitor

Sceglietelo in **Monitor** (segnaposto **Seleziona monitor**). **Nome visualizzato**, il testo che leggono i visitatori, si compila con il nome del monitor e lo segue se scegliete un altro monitor, finché non digitate un nome vostro. Viene salvato separatamente dal nome del monitor, quindi rinominarlo qui non cambia nulla nel monitoraggio.

### Impostare le opzioni di visualizzazione, se volete

**Altri campi** è chiuso. Contiene **Descrizione** (Markdown facoltativo mostrato sotto la riga, adatto a una frase che spieghi cosa fa davvero il servizio; un'immagine al suo interno viene mostrata a ogni visitatore) e le [opzioni di visualizzazione](#opzioni-di-visualizzazione-di-una-risorsa). Lasciatelo chiuso e la risorsa riceve i valori predefiniti.

### Salvare la risorsa

Fate clic su **Aggiungi monitor**. La riga compare nel gruppo e sulla pagina di stato.
:::

In un gruppo a griglia, la finestra di dialogo chiede anche la riga e la colonna in cui va il monitor, sopra **Altri campi**; vedete [Layout a elenco o a griglia](#layout-a-elenco-o-a-griglia).

> [!TIP]
> Per mostrare più controlli come un'unica riga, aggiungete un [gruppo di monitor](/docs/monitor/monitor-groups). Con l'interruttore **Gruppi di monitor** attivo (**Impostazioni del progetto** > **Base** > **Prodotti**, che si salva non appena lo spostate), un link sotto l'elenco a discesa dice **Aggiungi invece un gruppo di monitor.** Fateci clic e **Monitor** diventa **Gruppo di monitor** (**Seleziona gruppo di monitor**); **Aggiungi invece un monitor.** torna indietro.

**Modifica risorsa**, la matita di una riga, si apre su ciò che la riga mostra: la riga di un gruppo di monitor su **Gruppo di monitor**, con il gruppo scelto, e quella di un monitor su **Monitor**. Con l'interruttore **Gruppi di monitor** attivo, il link sotto l'elenco a discesa dice **Mostra invece un monitor.** sulla riga di un gruppo e **Mostra invece un gruppo di monitor.** su quella di un monitor. Scambia l'elenco a discesa solo in quella finestra di dialogo, e salvando la riga mostra invece ciò che avete scelto. **Nome visualizzato** segue la nuova scelta finché è ancora il nome di ciò che la riga mostrava, e resta com'è se avete rinominato la riga. Nell'elenco, la riga di un gruppo il cui nome visualizzato è quello del gruppo stesso dice **Uguale al nome del gruppo di monitor**.

### Aggiungerne diversi insieme

**Aggiungi più elementi** (anche **Aggiungi più monitor** nel menu **Altre azioni**) apre **Aggiungi più monitor**. Anche questa è una sola pagina: una selezione multipla **Monitor**, poi gli stessi **Altri campi** chiusi, le cui opzioni di visualizzazione si applicano a ogni monitor che scegliete. Ogni risorsa prende nome visualizzato e descrizione dal proprio monitor, e **Aggiungi monitor** li aggiunge tutti. È il modo più veloce per popolare una nuova pagina.

La selezione multipla ha una scheda **Etichette**: fate clic su un'etichetta e ogni monitor che la porta viene selezionato in una volta.

I gruppi di monitor si aggiungono allo stesso modo. Con l'interruttore **Gruppi di monitor** attivo, **Altre azioni** ha anche **Aggiungi più gruppi di monitor**, che apre **Aggiungi più gruppi di monitor**: una selezione multipla **Gruppi di monitor**, poi gli stessi **Altri campi** chiusi. Ogni risorsa prende nome visualizzato e descrizione dal proprio gruppo di monitor, e **Aggiungi gruppi di monitor** li aggiunge tutti; un gruppo di monitor già sulla pagina resta com'è ed è elencato sotto **Già aggiunti**. Il link sotto la selezione multipla, **Aggiungi invece gruppi di monitor.** o **Aggiungi invece dei monitor.**, passa da una finestra all'altra e mantiene le opzioni di visualizzazione che avete impostato. In un gruppo vuoto, **Aggiungi più elementi** si apre sui gruppi di monitor quando **Aggiungi monitor** è stato passato a loro.

### Aggiungere due volte per etichetta è sicuro

Una pagina di stato elenca un monitor una sola volta. L'aggiunta è idempotente, quindi scegliere di nuovo la stessa etichetta dopo aver etichettato qualche nuovo monitor aggiunge solo quelli nuovi: i monitor già sulla pagina restano esattamente come sono, con il nome visualizzato e le opzioni che avete dato loro.

Il riepilogo alla fine dell'aggiunta multipla lo dice: i monitor aggiunti sono elencati sotto **Aggiunto**, e quelli che c'erano già sotto **Già aggiunti**. Niente viene segnalato come errore, e niente viene scritto per loro.

La stessa regola vale ovunque venga creata una risorsa. Aggiungere un monitor che è già sulla pagina dal modulo di aggiunta singola, o far puntare una risorsa esistente verso di esso dal modulo di modifica, viene rifiutato con *«This monitor is already added to this status page»*, anche quando la risorsa esistente si trova in un altro gruppo, perché un visitatore vedrebbe comunque il monitor due volte. Per mostrare un monitor in un altro gruppo, eliminate la risorsa che ha già e aggiungetelo dove volete.

Una risorsa mostra un monitor o un gruppo di monitor, mai entrambi e mai nessuno dei due. Puntare una risorsa su uno svuota l'altro, quindi passare una riga da un monitor a un gruppo di monitor è un'unica modifica. Tramite l'API, una risorsa che li nomina entrambi viene rifiutata con *«A status page resource shows a monitor or a monitor group, not both. Send one of them.»*, e una che non ne nomina nessuno, o una modifica che la lascerebbe senza nessuno dei due, con *«A status page resource needs a monitor or a monitor group to show»*.

## Opzioni di visualizzazione di una risorsa

La sezione **Altri campi** è la stessa nel modulo di aggiunta singola e nella finestra di dialogo multipla. Parte chiusa in entrambi, e anche in **Modifica risorsa**, dove la sua intestazione chiusa mostra cosa non è al valore predefinito. Tutto qui vale per singola risorsa: due righe dello stesso gruppo possono essere configurate in modo diverso.

| Campo | Predefinito | Cosa fa |
| ----- | ------- | ------------ |
| **Tooltip** (`displayTooltip`) | Vuoto | Mostrato come tooltip accanto alla risorsa sulla vostra pagina di stato. Usatelo per l'ambito: «Clienti negli Stati Uniti e nell'UE». |
| **Mostra stato attuale della risorsa** (`showCurrentStatus`) | Attivo | Mostra lo stato attuale, come operativo, degradato o offline, accanto alla riga. |
| **Mostra % di uptime** (`showUptimePercent`) | Disattivo | Mostra una percentuale di tempo di attività accanto alla risorsa. |
| **Seleziona precisione del tempo di attività** (`uptimePercentPrecision`) | Un decimale | Compare quando **Mostra % di uptime** è attivo, e allora è obbligatorio. |
| **Mostra grafico cronologia stato** (`showStatusHistoryChart`) | Attivo | Mostra le barre giornaliere della cronologia del tempo di attività della risorsa. |

Anche **Nome visualizzato** (`displayName`) e **Descrizione** (`displayDescription`) servono solo alla visualizzazione: non cambiano mai il monitor stesso.

## Percentuali di tempo di attività e grafici della cronologia

**Mostra % di uptime** e **Mostra grafico cronologia stato** leggono entrambi un'unica impostazione valida per tutta la pagina: quanti giorni coprono. È **Cronologia uptime** nella scheda **Cosa mostra la tua pagina di stato** in **Pagine di stato → la vostra pagina → Avanzato → Impostazioni**. Accetta da 1 a 90 giorni e vale 90 per impostazione predefinita. Quindi attivate gli interruttori risorsa per risorsa, poi impostate la finestra una sola volta per tutta la pagina.

**La precisione è una questione di giudizio.** **Seleziona precisione del tempo di attività** offre `99% (No Decimal)`, `99.9% (One Decimal)`, `99.99% (Two Decimal)` e `99.999% (Three Decimal)`. Più decimali sembrano precisi e invitano a discutere del terzo; se pubblicate uno SLA a tre nove, adeguatevi a quello e non andate oltre.

I gruppi hanno le proprie copie di questi interruttori (vedete sotto), quindi un gruppo può mostrare una percentuale complessiva mentre i monitor al suo interno restano silenziosi, o viceversa.

I colori delle barre del grafico della cronologia si impostano in **Altre impostazioni** nella pagina **Aspetto**, e quali stati dei monitor contano come «inattivo» in **Conta come inattività**, nella scheda **Cosa mostra la tua pagina di stato** delle **Impostazioni**; entrambi sono descritti in [Branding e domini della pagina di stato](/docs/status-pages/branding-and-domains).

Ogni barra è un giorno. Passa il puntatore su una barra o fai clic su di essa (toccala sul telefono, o premi Invio dalla tastiera) per leggere la giornata: il suo tempo di attività, quanto è durato ogni stato, gli incidenti dichiarati quel giorno e la manutenzione programmata che vi si è svolta, ciascuno con un link alla propria pagina. Su una pagina che mostra gli episodi ma non gli incidenti, la giornata elenca invece l'episodio a cui appartiene ciascuno dei suoi incidenti, una sola volta, con un link alla pagina dell'episodio. Un giorno con manutenzione programmata ha una fascia blu in cima alla sua barra e, finché un evento è in corso, ogni risorsa dei suoi monitor mostra «In manutenzione» accanto al nome. La manutenzione non cambia né il colore di una barra né il tempo di attività, che vengono dagli stati del monitor. Un evento con un **Cambia lo stato del monitor in** conta il suo tempo come quello stato: per contare il lavoro pianificato come tempo di attività, dagli uno stato che non sia tra quelli di **Conta come inattività** della pagina. Un evento senza stato esclude il suo tempo dalle barre e dal tempo di attività, come viene escluso il tempo con il monitoraggio disattivato: niente ha controllato il monitor, quindi lo stato in cui è rimasto non dice nulla del lavoro. Un giorno che quel tempo riempie indica **In pausa per manutenzione programmata**, non **Non monitorato**. Vedi [Cosa influenza un evento](/docs/scheduled-maintenance/index#cosa-influenza-un-evento).

Ogni barra è un giorno nel fuso orario del lettore, lo stesso in cui la pagina mostra tutti gli altri orari, quindi l'ultima barra è il suo oggi. La barra di un gruppo di monitor mostra per quanto tempo il gruppo stesso è rimasto in ciascuno stato quel giorno: in ogni momento il gruppo ha lo stato peggiore tra i suoi monitor, quindi gli stati di un giorno sommano il tempo in cui almeno uno dei suoi monitor veniva controllato, e mai più del giorno.

**Orario di servizio.** Il tempo di attività si misura 24 ore su 24, a meno che tu non dia alla pagina un orario di servizio, per esempio dal lunedì al sabato dalle 08:00 alle 20:00, in **Altre impostazioni** → **Orario di servizio** nella stessa pagina **Impostazioni**. Ogni percentuale e ogni barra sono allora solo di quell'orario, e una riga sopra le risorse dice ai visitatori qual è. Ogni barra è un giorno nel fuso orario dell'orario di servizio, lo stesso per ogni visitatore. Un giorno che non ne ha, come una domenica di chiusura o una festività, ha una barra grigia che riporta **Fuori dall'orario di servizio**: né attivo né inattivo, e i suoi incidenti restano elencati. Controlli, incidenti, avvisi e notifiche agli iscritti continuano 24 ore su 24. Gli SLO hanno un [orario di servizio](/docs/slo/introduction#orario-di-servizio) proprio.

## Gruppi

Alla maggior parte dei gruppi serve solo un nome.

:::steps
### Fare clic su New Group

Si apre **Crea un nuovo gruppo della pagina di stato**: due campi, poi due sezioni chiuse.

### Dare un nome al gruppo

Digitate il **Nome gruppo**: l'intestazione di sezione che vedono i visitatori.

### Annidarlo, se appartiene a un altro gruppo

Scegliete un **Gruppo padre**, oppure lasciate **Nessun gruppo padre (livello principale)**. **Aggiungi un sottogruppo** nei menu di un gruppo lo compila per voi.

### Creare il gruppo

Fate clic su **Crea gruppo della pagina di stato**. Il gruppo compare nel navigatore, pronto per i monitor.
:::

I due campi sono **Nome gruppo** (`name`) e **Gruppo padre** (`parentStatusPageGroupId`). Le due sezioni chiuse contengono tutto il resto:

- **Layout**: la sua intestazione chiusa dice **Elenco** o **Griglia**. Contiene **Modalità di visualizzazione** e gli assi di una griglia (vedete [Layout a elenco o a griglia](#layout-a-elenco-o-a-griglia)), e si apre da sola su un gruppo a griglia.
- **Altri campi**: le copie, a livello di gruppo, delle opzioni delle risorse:
  - **Descrizione gruppo** (`description`): Markdown facoltativo, mostrato sotto l'intestazione. Un'immagine al suo interno viene mostrata a ogni visitatore.
  - **Espandi sulla pagina di stato per impostazione predefinita** (`isExpandedByDefault`): attivo per impostazione predefinita; indica se la sezione parte aperta o chiusa per i visitatori.
  - **Mostra stato attuale del gruppo** (`showCurrentStatus`): attivo per impostazione predefinita. Mostra uno stato accanto all'intestazione del gruppo.
  - **Aggregazione dello stato** (`statusAggregation`): **Stato peggiore** per impostazione predefinita; indica come il gruppo aggrega gli stati delle sue risorse (**Stato peggiore**, **Interruzione parziale**, **Soglia offline** o **Stato migliore**), con **Offline Threshold (%)** (`offlineThresholdPercent`) quando si sceglie **Soglia offline**.
  - **Mostra % di uptime** (`showUptimePercent`): disattivo per impostazione predefinita, con **Seleziona precisione del tempo di attività** quando è attivo.

Per modificare un gruppo, usate **Modifica gruppo** nell'intestazione del riquadro, oppure **Edit group** nel menu della riga del navigatore: si apre **Modifica gruppo della pagina di stato**, con un pulsante **Salva modifiche**. L'intestazione del riquadro mostra dei chip per le impostazioni attive (**Griglia**, **Compresso per impostazione predefinita**, **Uptime %**), così vedete come è configurato un gruppo senza aprire il modulo.

### Gestire un gruppo

| Dove | Azioni |
| ----- | ------- |
| Il menu della riga del navigatore | **Edit group**, **Sposta su**, **Sposta giù**, **Mostra ID**, **Delete group** |
| Il menu **Altre azioni** del riquadro | **Modifica questo gruppo**, **Aggiungi un sottogruppo**, **Sposta il gruppo in alto**, **Sposta il gruppo in basso**, **Mostra l'ID del gruppo**, **Aggiorna**, **Elimina questo gruppo** |

Un gruppo salvato senza nome compare come **Gruppo senza titolo**, buon segno che volevate scrivere qualcosa.

## Annidare i gruppi

I gruppi si annidano: impostate **Gruppo padre** sul gruppo figlio, oppure usate **Add a sub group inside this group** nel navigatore. Il testo di aiuto del modulo descrive la forma per cui è pensato (qualcosa come Unità aziendali › Regione › Mercato), e ogni livello mostra lo stato e il tempo di attività complessivi di tutto ciò che sta sotto.

Quando un gruppo ha figli, il riquadro delle risorse mostra una riga di chip **Sottogruppi** che porta direttamente a ciascuno, così percorrete la gerarchia senza tornare al navigatore.

L'annidamento ripaga sulle pagine grandi: un provider di hosting con regioni dentro i prodotti, o un rivenditore con mercati dentro le unità di business. Su una pagina con dodici monitor, un solo livello piatto è più semplice.

## Layout a elenco o a griglia

La sezione **Layout** del modulo del gruppo imposta la **Modalità di visualizzazione** (`viewMode`) del gruppo, che cambia il modo in cui il gruppo compare sulla pagina di stato.

| Se volete… | Scegliete |
| --------------- | ---- |
| Mostrare un semplice elenco verticale di servizi, uno per riga | **Elenco** (il predefinito) |
| Mostrare lo stesso servizio in più regioni o tenant come una matrice | **Griglia** |

Scegliete **Griglia** e compaiono altri quattro campi:

| Campo | Cosa inserire |
| ----- | ------------- |
| **Etichetta dell'asse delle righe** | Il nome della dimensione delle righe, segnaposto `Service`. |
| **Valori dell'asse delle righe** | Le righe, aggiunte una alla volta con **Add Row** (segnaposto `e.g. Auth`). |
| **Etichetta dell'asse delle colonne** | La dimensione delle colonne, segnaposto `Region`. |
| **Valori dell'asse delle colonne** | Le colonne, aggiunte con **Add Column** (segnaposto `e.g. US-East`). |

Ogni monitor di un gruppo a griglia occupa una cella, quindi **Aggiungi monitor** e la finestra di dialogo multipla chiedono riga e colonna insieme al monitor, con le vostre etichette degli assi.

> [!IMPORTANT]
> Impostate gli assi prima di aggiungere i monitor. Un gruppo a griglia senza righe né colonne mostra un avviso che non c'è ancora dove mettere un monitor, con un pulsante **Configura la griglia** che apre il modulo del gruppo sulla sua sezione **Layout**, e il suo pulsante **Aggiungi monitor** sparisce finché non lo fate.

## Ordinare ciò che vedono i visitatori

L'ordine lo decidete voi, non l'alfabeto:

| Cosa | Come riordinarlo |
| ---- | ------------------ |
| Le risorse dentro un gruppo | Trascinate una riga. Il riquadro lo dice: **Trascina una riga per cambiare l'ordine che vedono i visitatori**. |
| I gruppi tra loro | **Sposta su** / **Sposta giù** nel menu della riga del navigatore, oppure **Sposta il gruppo in alto** / **Sposta il gruppo in basso** in **Altre azioni**. |
| Le risorse senza gruppo | Stanno in **Inizio della pagina** e compaiono sempre sopra ogni gruppo, quindi mettete lì la cosa che tutti controllano per prima. |

**Due casi in cui il trascinamento è disattivato.** Una ricerca nella casella **Search in {group}...** disattiva il riordino (il riquadro dice `N of M shown · drag to reorder is off while filtering`), quindi svuotate prima la ricerca. E i gruppi a griglia non si riordinano mai trascinando, perché il posto di un monitor deriva dalla sua riga e dalla sua colonna.

Mettete in cima il servizio su cui vi fanno più domande. I visitatori che arrivano sulla pagina durante un'interruzione di solito smettono di leggere dopo la prima schermata.

## Aggiungere monitor automaticamente con le regole dei monitor

Una regola dei monitor aggiunge monitor alla pagina per voi: descrivete i monitor una volta, e ogni monitor corrispondente finisce nel gruppo che avete scelto. Le trovate in **Regole → Regole dei monitor**, subito sotto Risorse nel menu laterale della pagina.

:::steps
### Aprire Monitor Rules

Aprite la pagina di stato, scegliete **Regole dei monitor** nella sezione **Regole** del suo menu laterale (fate clic sul titolo della sezione se è chiusa) e fate clic su **Crea regola dei monitor**.

### Indicare a quali monitor corrisponde

In **Corrispondenza**, aggiungete almeno una condizione su **Etichette del monitor** (corrisponde un monitor che ne porta una qualsiasi), **Nome del monitor** o **Descrizione del monitor**. Con due o più condizioni, scegliete se un monitor deve soddisfarle tutte o una sola. I due modelli accettano un'espressione regolare senza distinzione tra maiuscole e minuscole (`^api-.*`) o un carattere jolly `*` (`*checkout*`); `.*` corrisponde a ogni monitor.

### Scegliere il gruppo

In **Gruppo**, scegliete **Aggiungi i monitor a**, oppure lasciatelo vuoto per aggiungere i monitor in cima alla pagina. Il **Nome** della regola viene compilato da qui, per esempio "Aggiungi monitor a Sito web", finché non ne digitate uno vostro. **Altri campi** contiene le stesse opzioni di visualizzazione di una risorsa e la **Descrizione** della regola; su una regola, **Mostra % di uptime** parte attivo.

### Salvare la regola

La regola viene eseguita subito su ogni monitor già esistente, e l'elenco mostra il gruppo a cui aggiunge i monitor sotto **Aggiunge i monitor a**. Una nuova regola è attiva: il suo interruttore **Abilitato** si trova nel suo modulo di modifica.
:::

Dopo di che, una regola viene eseguita di nuovo per un monitor ogni volta che ne viene creato uno o cambiano le sue etichette, il suo nome o la sua descrizione. Una regola rimuove solo le risorse che ha aggiunto: disattivarla o eliminarla le toglie dalla pagina, e un monitor aggiunto a mano non viene mai toccato. Un monitor già presente sulla pagina non viene mai aggiunto due volte.

## Aggiungere gruppi di monitor automaticamente con le regole dei gruppi di monitor

Se nel vostro progetto i gruppi di monitor sono attivi, una regola dei gruppi di monitor fa per i gruppi di monitor ciò che una regola dei monitor fa per i monitor: ogni gruppo di monitor corrispondente viene aggiunto, come una sola riga, al gruppo che avete scelto. Le trovate in **Regole → Regole dei gruppi di monitor**, sotto Regole dei monitor nel menu laterale della pagina.

:::steps
### Aprire Regole dei gruppi di monitor

Aprite la pagina di stato, scegliete **Regole dei gruppi di monitor** nella sezione **Regole** del suo menu laterale e fate clic su **Crea regola dei gruppi di monitor**.

### Indicare a quali gruppi di monitor corrisponde

In **Corrispondenza**, aggiungete almeno una condizione su **Etichette del gruppo di monitor** (corrisponde un gruppo di monitor che ne porta una qualsiasi) o **Nome del gruppo di monitor**. Il nome accetta un'espressione regolare senza distinzione tra maiuscole e minuscole (`^team-.*`) o un carattere jolly `*` (`*checkout*`); `.*` corrisponde a ogni gruppo di monitor.

### Scegliere dove vanno i gruppi di monitor

In **Gruppo**, scegliete **Aggiungi i gruppi di monitor a**, oppure lasciatelo vuoto per aggiungere i gruppi di monitor in cima alla pagina. Il **Nome** della regola viene compilato da qui, per esempio "Aggiungi gruppi di monitor a Sito web". **Altri campi** contiene le stesse opzioni di visualizzazione di una regola dei monitor.

### Salvare la regola dei gruppi di monitor

La regola viene eseguita subito su ogni gruppo di monitor già esistente. Ogni riga che aggiunge prende il nome del suo gruppo di monitor.
:::

Dopo di che, una regola viene eseguita di nuovo per un gruppo di monitor ogni volta che ne viene creato uno o cambiano le sue etichette o il suo nome. Come per le regole dei monitor, una regola rimuove solo le righe che ha aggiunto, e un gruppo di monitor già presente sulla pagina non viene mai aggiunto due volte. In Terraform, la regola è la risorsa `oneuptime_status_page_monitor_group_rule`, e una riga che ha aggiunto la indica in `status_page_monitor_group_rule_id`.

## Importare gruppi da CSV

Costruire a mano una gerarchia profonda è noioso. **Importa gruppi da CSV**, nel menu a tre puntini dell'intestazione della scheda, apre la finestra di dialogo **Importa gruppi da CSV**.

:::steps
### Scaricare il modello

Fate clic su **Scarica il modello CSV** per ottenere `status-page-groups-template.csv`.

### Compilarlo

Una riga per gruppo. Solo `name` è obbligatorio; le colonne sono elencate sotto.

### Caricare e vedere l'anteprima

Fate clic su **Scegli file CSV**, scegliete il vostro file, poi **Anteprima dell'importazione** per controllare cosa verrà creato prima che venga scritto qualcosa.

### Importare

Avviate l'importazione. Una tabella **Risultati dell'importazione** elenca ogni riga come **Creato**, **Non riuscito** o **Saltato**, con il motivo, così una riga sbagliata non sparisce mai in silenzio.
:::

| Colonna | Cosa imposta |
| ------ | ------------ |
| `name` | Il nome del gruppo. Obbligatorio. |
| `parentName` | Il nome del gruppo in cui questo è annidato. |
| `description` | La descrizione del gruppo. |
| `isExpandedByDefault` | Se la sezione parte aperta per i visitatori. |
| `showCurrentStatus` | Se accanto all'intestazione del gruppo compare uno stato. |
| `showUptimePercent` | Se accanto al gruppo compare una percentuale di tempo di attività. |
| `uptimePercentPrecision` | Quanti decimali usa quella percentuale. |
| `viewMode` | `List` o `Grid`. |
| `rowAxisLabel` | Il nome della dimensione delle righe, per un gruppo a griglia. |
| `rowAxisValues` | I valori delle righe, per un gruppo a griglia. |
| `columnAxisLabel` | Il nome della dimensione delle colonne, per un gruppo a griglia. |
| `columnAxisValues` | I valori delle colonne, per un gruppo a griglia. |
| `statusAggregation` | `Worst Status`, `Partial Outage`, `Threshold` o `Best Status`. |
| `offlineThresholdPercent` | Percentuale offline (da 1 a 100), quando `statusAggregation` è `Threshold`. |

L'importazione crea gruppi, non risorse: aggiungete poi i monitor con **Aggiungi monitor**, **Aggiungi più elementi** o una regola dei monitor.

## Risoluzione dei problemi

:::details «This monitor is already added to this status page»
Una pagina elenca ogni monitor una sola volta, anche tra gruppi diversi. Il monitor ha già una risorsa, magari in un altro gruppo o aggiunta da una regola dei monitor. Cercatelo nel navigatore, eliminate quella risorsa e aggiungete il monitor dove volete.
:::

:::details «A status page resource needs a monitor or a monitor group to show»
L'API, Terraform o uno script ha inviato una risorsa senza monitor né gruppo di monitor, o una modifica che svuota ciò che mostra. Inviate `monitorId` o `monitorGroupId`, uno dei due. Per puntare una risorsa sull'altro tipo, inviate il nuovo nella stessa modifica: il vecchio viene svuotato. Le risorse che prima di questa regola non mostravano nessuno dei due non sono mai state mostrate ai visitatori, e un aggiornamento le elimina.
:::

:::details Un monitor che ho aggiunto non compare sulla pagina di stato
Controllate se il monitor è archiviato: la riga di un monitor archiviato viene omessa finché non lo togliete dall'archivio. Controllate anche il gruppo: un gruppo impostato per partire chiuso (**Espandi sulla pagina di stato per impostazione predefinita** disattivo) nasconde le sue righe finché un visitatore non lo apre.
:::

:::details In un gruppo a griglia non c'è il pulsante Aggiungi monitor
La griglia non ha ancora righe né colonne. Fate clic su **Configura la griglia**, aggiungete i valori degli assi nella sezione **Layout** e **Aggiungi monitor** ritorna.
:::

:::details Non riesco a trascinare le righe
Svuotate la casella **Search in {group}...**: il riordino è disattivato mentre il riquadro è filtrato. I gruppi a griglia non si riordinano mai trascinando.
:::

## Passaggi successivi

:::cards
- [Branding e domini della pagina di stato](/docs/status-pages/branding-and-domains): Logo, favicon, colori del grafico della cronologia e il vostro dominio.
- [Iscritti e annunci](/docs/status-pages/subscribers): Chi viene avvisato quando queste risorse cambiano.
- [Una pagina di stato per pubblico](/docs/status-pages/one-status-page-per-audience): Lo stesso monitor su molte pagine, e un incidente che ne raggiunge solo alcune.
- [API pubblica](/docs/status-pages/public-api): Leggere risorse, gruppi e tempo di attività come JSON.
:::
