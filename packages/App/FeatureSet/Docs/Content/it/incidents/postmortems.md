# Post-mortem

Un post-mortem è il resoconto dopo un incidente: cosa è successo, perché, quanto è costato ai vostri utenti e cosa cambia ora. In OneUptime lo scrivete sull'incidente stesso. Il vostro team lo scrive insieme: chiunque lo abbia aperto vede ogni modifica mentre viene digitata, e può commentarne le parole e menzionare le persone di cui ha bisogno. Può partire da un vostro modello o da una bozza di OneUptime AI, e può essere pubblicato sulla vostra pagina di stato come aggiornamento finale dell'incidente. Ogni post-mortem ha anche uno stato, e **Incidenti → Post-mortem** elenca il post-mortem di ogni incidente, così vedete quali sono ancora da fare.

:::cards
- [Scrivere un post-mortem](#scrivere-un-post-mortem): Nella pagina Post-mortem dell'incidente, insieme e in tempo reale.
- [Commentare e menzionare le persone](#commentare-e-menzionare-le-persone): Discuterne le parole e coinvolgere le persone di cui ha bisogno.
- [Cronologia delle versioni](#cronologia-delle-versioni): Ogni versione precedente, da confrontare e ripristinare.
- [Partire da un modello o da una bozza dell'IA](#partire-da-un-modello-o-da-una-bozza-dellia): La vostra traccia, o una che OneUptime AI compila.
- [Pubblicarlo sulla vostra pagina di stato](#pubblicarlo-sulla-vostra-pagina-di-stato): Mostrarlo ai clienti e avvisare gli iscritti una sola volta.
- [Seguire a che punto è ogni post-mortem](#seguire-a-che-punto-è-ogni-post-mortem): Non iniziato, Bozza, Completato o uno stato vostro.
- [Vedere tutti i post-mortem](#vedere-tutti-i-post-mortem): Filtrare per proprietario, gravità e stato per trovare quelli ancora da fare.
- [Seguire le azioni da intraprendere](#seguire-le-azioni-da-intraprendere): Cosa farà il team, chi è il proprietario di ciascuna e cosa è diventata.
- [Post-mortem degli episodi](#post-mortem-degli-episodi): Un unico resoconto per un gruppo di incidenti.
:::

## Come nasce un post-mortem

Un post-mortem ha tre parti, tutte sull'incidente: ciò che dice, che il vostro team scrive insieme e che OneUptime conserva come nota del post-mortem dell'incidente, in Markdown; i suoi allegati, come screenshot e report; e se compare sulla vostra pagina di stato. Si trovano nella pagina **Post-mortem** dell'incidente, sotto **Indagine** nel suo menu laterale. Ciò che dice si trova nella scheda **Post-mortem**, con i suoi commenti e le sue versioni precedenti; gli allegati e la pagina di stato si trovano nella scheda **Pubblicazione**, sotto di essa. Un post-mortem ha anche uno stato, che dice a che punto è, e dei proprietari: quelli dell'incidente.

```mermaid title="Da un incidente risolto a un post-mortem pubblicato"
flowchart TB
    R["L'incidente è risolto"] --> A["OneUptime AI lo scrive,<br/>se le bozze sono attive"]
    R --> W["Oppure lo iniziate voi:<br/>vuoto, modello o IA"]
    A --> E["Il team lo scrive<br/>insieme"]
    W --> E
    E --> P{"Pubblicarlo sulla<br/>pagina di stato?"}
    P -->|"Sì"| S["La pagina di stato<br/>lo mostra"]
    S --> N["Gli iscritti vengono<br/>avvisati una volta"]
    P -->|"No"| K["Resta nel vostro team"]
```

## Scrivere un post-mortem

:::steps
### Aprire il post-mortem

Aprite l'incidente, poi fate clic su **Post-mortem** sotto **Indagine** nel suo menu laterale. La scheda **Post-mortem** mostra lo **Stato** e i **Proprietari** del post-mortem, poi, sotto di essi, i fatti da cui viene scritto, ricavati dall'incidente: la sua **Gravità**, quando è iniziato (**Iniziata**), il suo **Tempo di riconoscimento** e **Tempo di risoluzione**. Finché l'incidente è ancora aperto, i fatti mostrano anche quanto è durato finora (**Durata**). Una volta risolto l'incidente, mostrano **Durata** solo se è stato riaperto e poi risolto di nuovo, perché altrimenti coincide con il tempo di risoluzione. **Aggiungi proprietari**, accanto ai proprietari, rende una persona o un team del vostro progetto proprietario dell'incidente direttamente lì.

### Iniziare a scrivere

Fate clic nel post-mortem, sotto i fatti, e scrivete. Selezionate delle parole per formattarle: un menu sopra di esse, o sotto su uno schermo touch, offre **Grassetto**, **Corsivo**, **Barrato**, **Codice** e **Collegamento**. Titoli, elenchi, elenchi di attività, tabelle e citazioni sono blocchi. Digitate `/` per aggiungere un blocco: **Cronologia dell'incidente** inserisce i cambi di stato e le note dell'incidente come tabella, dal più vecchio, e **Sezioni del post-mortem** le sezioni a cui risponde un post-mortem, dal riepilogo alle lezioni apprese, ciascuna con una riga che dice cosa ci va. Finché il post-mortem è vuoto, **Inizia con**, sotto di esso, offre le stesse cose, più un modello o una bozza di OneUptime AI: vedere [Partire da un modello o da una bozza dell'IA](#partire-da-un-modello-o-da-una-bozza-dellia).

Per seguire un collegamento, fateci clic sopra: una scheda sotto di esso mostra dove porta, e un clic sull'indirizzo lo apre in una nuova scheda del browser. Accanto all'indirizzo, **Modifica collegamento** cambia dove porta e **Rimuovi collegamento** lascia le sue parole come testo semplice. Ctrl+clic (⌘+clic su un Mac) o un clic con il tasto centrale apre subito un collegamento, così come Alt+Invio (⌥↵ su un Mac) con il cursore al suo interno. Chi può solo leggere il post-mortem apre un collegamento con un clic.

### Scriverlo insieme

Chiunque abbia il post-mortem aperto può scriverlo nello stesso momento: ogni modifica compare agli altri mentre viene digitata, con il cursore e il nome di chi scrive. L'intestazione della scheda mostra chi altro lo ha aperto, e se le vostre modifiche vengono conservate: **Salvataggio…**, poi **Salvato**.

### Aggiungere immagini

Incollate uno screenshot nel punto giusto, oppure trascinatevi le immagini dal vostro computer. Potete anche digitare `/` e scegliere **Carica immagine**. Un'immagine può pesare fino a 10 MB. Gli altri la vedono pochi secondi dopo il caricamento. Fate clic su un'immagine per cambiarne la dimensione o toglierla.

Chiunque possa leggere il post-mortem ne vede le immagini: il vostro team e, una volta che il post-mortem vi è pubblicato, i visitatori della vostra pagina di stato.

### Allegare i file

Report, cronologie e altri file vanno nella scheda **Pubblicazione**, sotto il post-mortem: fate clic su **Modifica pubblicazione**, aggiungeteli in **Allegati del postmortem** e fate clic su **Salva modifiche**.
:::

Non c'è un pulsante Salva: ogni modifica viene conservata mentre viene digitata. La nota del post-mortem dell'incidente segue tre secondi dopo una pausa nella digitazione, e almeno ogni 20 secondi mentre si continua a scrivere, così la pagina di stato, OneUptime AI e l'API leggono ciò che il vostro team ha scritto. Le prime parole spostano lo stato del post-mortem da **Non iniziato** a **Bozza**: vedere [Come avanza un post-mortem](#come-avanza-un-post-mortem).

Una sessione di modifica termina quando nessuno ha modificato il post-mortem per due minuti. Una sessione che lo ha cambiato viene registrata una volta nel feed dell'incidente, con il post-mortem com'è in quel momento, e pubblicata nel canale Slack o Microsoft Teams dell'incidente se ne ha uno. Viene conservata anche come versione: vedere [Cronologia delle versioni](#cronologia-delle-versioni). Finché il post-mortem non è pubblicato, nessun iscritto della pagina di stato ne viene a conoscenza. The entry is one line with a link to the postmortem, rather than the postmortem itself.

Scrivere un post-mortem richiede il ruolo Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore degli incidenti o Membro degli incidenti, oppure un ruolo personalizzato con il permesso Edit Incident. Chi può leggere l'incidente può leggerne il post-mortem. Chi non può scriverlo vede **Sola lettura** nell'intestazione della scheda, e il post-mortem così com'è scritto.

Per scrivere senza nient'altro sullo schermo, fate clic su **Schermo intero**, il pulsante quadrato accanto a **⋯** nell'intestazione della scheda, oppure nel menu **⋯**. Il post-mortem riempie allora la finestra, sotto una barra che nomina l'incidente e tiene in vista chi altro lo ha aperto, se le vostre modifiche vengono conservate, i commenti e il menu **⋯**. Su uno schermo ampio, i commenti restano accanto al post-mortem e scorrono con esso. Entrando e uscendo non si riapre nulla: le parole che stavate leggendo restano dov'erano, e così un commento che stavate scrivendo. **Esci da schermo intero**, o Esc, lo riporta alla pagina; un Esc che chiude un menu, una finestra di dialogo o l'elenco `/` fa solo quello. Chiunque possa leggere il post-mortem può leggerlo a schermo intero.

## Commentare e menzionare le persone

Discutete il post-mortem dove viene scritto. **Commenti**, accanto al post-mortem su uno schermo ampio e sotto di esso altrimenti, elenca i thread aperti: quelli sulle parole del post-mortem, nell'ordine in cui compaiono le parole, poi quelli sull'intero post-mortem. Il pannello compare finché ci sono thread aperti, e il pulsante nell'intestazione della scheda che li conta, **Mostra commenti** o **Nascondi commenti**, lo mostra e lo nasconde.

Accanto a un post-mortem lungo, i commenti scorrono man mano che leggete: i thread sul testo che è sullo schermo diventano visibili, con una linea lungo il bordo. Se scorrete i commenti o aprite un thread, restano dove sono finché non scorrete di nuovo il post-mortem; una risposta che state scrivendo resta visibile finché non la pubblicate. **3 thread più in alto** e **4 thread più in basso**, sopra e sotto l'elenco, contano i thread aperti che non si vedono, e un clic porta ad essi.

- Per commentare alcune parole, selezionatele e fate clic su **Commento** nel menu sopra di esse. Le parole restano evidenziate finché il thread è aperto: fate clic su di esse per aprire il thread, oppure fate clic sul thread per trovarle: compaiono sullo schermo e si illuminano per un attimo.
- Per commentare l'intero post-mortem, fate clic su **Commenta il post-mortem**, il pulsante + in cima a **Commenti**. Su un post-mortem che nessuno ha ancora commentato, **Mostra commenti** apre **Commenti** con la casella di testo per il primo commento.
- **Risposta**, sotto un thread, permette di rispondervi, e **Risolvi**, il segno di spunta sul suo primo commento, lo chiude. **Mostra thread risolti** elenca quelli chiusi, ciascuno con chi lo ha risolto, e **Riapri**, dove c'era **Risolvi**, ne riapre uno.
- Nel menu **⋯** di un commento, il suo autore può cambiarlo con **Modifica**, e il suo autore, un Proprietario del progetto o un Amministratore del progetto possono eliminarlo con **Elimina**. Eliminare il commento che apre un thread elimina anche le sue risposte.

Per menzionare qualcuno, digitate `@` e parte del suo nome, nel post-mortem o in un commento, e sceglietelo tra le persone del progetto. Viene avvisato via email e notifica push, con le parole intorno alla menzione e un link al post-mortem, a meno che non cambi la sua impostazione **Menzionato in un post-mortem** in **Impostazioni utente → Impostazioni notifiche**, nella scheda **Incidenti**.

- Un commento avvisa le persone che menziona entro un minuto, ciascuna una sola volta, anche se viene modificato in seguito.
- Il post-mortem le avvisa quando termina la sua sessione di modifica, quindi un nome digitato e poi cancellato non avvisa nessuno, e chi era già menzionato prima non viene avvisato di nuovo. The message names the person who mentioned them, even when others edited the postmortem after them.
- Vengono avvisati solo i membri del progetto che possono leggere l'incidente, mai la persona che li ha menzionati.

Commentare richiede il ruolo Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore degli incidenti o Membro degli incidenti, oppure un ruolo personalizzato con il permesso corrispondente sui commenti del post-mortem: Create Postmortem Comment per commentare e rispondere, Edit Postmortem Comment per modificare i vostri commenti e per risolvere o riaprire i thread, e Delete Postmortem Comment per eliminare i vostri. Per leggere i commenti serve ciò che serve per leggere l'incidente. Come l'incidente, i commenti di un incidente privato sono visibili solo ai suoi utenti proprietari, ai membri dei suoi team proprietari, agli Amministratori del progetto e ai Proprietari del progetto.

## Cronologia delle versioni

**Cronologia versioni**, nel menu **⋯** della scheda **Post-mortem**, elenca le versioni precedenti del post-mortem, dalla più recente:

- una ogni volta che termina una sessione di modifica che lo ha cambiato, con l'ora in cui è terminata e chi lo ha modificato per ultimo;
- una contrassegnata con **Prima della sostituzione** ogni volta che un modello, una bozza dell'IA o un ripristino ha sostituito ciò che diceva;
- quelle salvate dal vostro team. Per salvarne una, digitate un nome sopra **Salva versione**, come **Inviato al cliente**, e fate clic sul pulsante: la versione conserva il post-mortem com'è adesso.

Fate clic su una versione per leggerla: **Modifiche da allora** mostra le righe aggiunte e rimosse da allora, e **Com'era** mostra la versione così com'era. **Ripristina questa versione** riporta il post-mortem a com'era, per tutti quelli che lo scrivono. Ciò che diceva subito prima viene prima conservato come versione, così anche un ripristino si può annullare.

Per portare il post-mortem altrove, aprite lo stesso menu **⋯**: **Copia come Markdown** lo copia com'è adesso, **Scarica Markdown** lo salva in un file con il nome dell'incidente, come `incident-42-postmortem.md`, e **Stampa o salva come PDF** apre la finestra di stampa del browser, dove potete stamparlo o salvarlo come PDF. Viene stampato solo il post-mortem: il nome dell'incidente e i fatti da cui è scritto, poi ciò che dice, senza i suoi commenti. Stampare la pagina dal browser, con Ctrl+P (⌘P su un Mac), stampa lo stesso. Chiunque possa leggere il post-mortem può fare tutte e tre le cose.

Salvare una versione richiede il ruolo Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore degli incidenti o Membro degli incidenti, oppure un ruolo personalizzato con il permesso Create Postmortem Version, e ripristinarne una richiede anche di poter scrivere il post-mortem. Per leggere le versioni serve ciò che serve per leggere l'incidente. Una versione non cambia mai, e solo i Proprietari del progetto e gli Amministratori del progetto possono eliminarne una, tramite l'API.

## Partire da un modello o da una bozza dell'IA

**Applica modello** e **Generate with AI** compilano il post-mortem al posto vostro. Si trovano nel menu **⋯** della scheda **Post-mortem**, e in **Inizia con**, sotto il post-mortem, finché è vuoto: **Applica modello** non appena il progetto ha un modello di post-mortem, e **Generate with AI** finché l'IA è attiva per il progetto. Un post-mortem vuoto riceve subito il modello o la bozza, per tutti quelli che lo scrivono: leggetelo e modificatelo come fareste con le vostre parole. Uno già scritto chiede prima conferma, con **Sostituire il post-mortem?**: **Sostituisci** sostituisce ciò che dice per tutti quelli che lo scrivono, e conserva ciò che diceva nella sua cronologia delle versioni, contrassegnato con **Prima della sostituzione**, così potete ripristinarlo. Vedere [Cronologia delle versioni](#cronologia-delle-versioni).

### Applicare un modello

**Applica modello** compare non appena il progetto ha un modello di post-mortem. I modelli si creano in **Incidenti → Impostazioni → Modelli e note → Modelli post-mortem**: vedere [Modelli di post-mortem](/docs/incidents/settings#modelli-post-mortem). Su OneUptime Cloud, i modelli richiedono il piano Growth.

Fate clic su **Applica modello**, sceglietene uno in **Seleziona modello** nel dialogo **Applica modello di analisi post-incidente** e fate clic su **Applica modello**. Se il progetto ha un solo modello, è già selezionato.

### Generarlo con l'IA

Fate clic su **Generate with AI**. Il dialogo **Genera post-mortem con l'IA** propone una traccia in **Seleziona modello**: **Standard Postmortem**, **Detailed Technical Postmortem** o **Brief Postmortem**, poi i vostri modelli di post-mortem. **Template Preview** mostra la traccia, e potete modificarla prima di generare.

Fate clic su **Generate with AI** in fondo al dialogo. OneUptime AI legge l'incidente (la sua descrizione, la causa principale e la correzione, la cronologia degli stati, le note pubbliche e private, i messaggi del suo canale Slack o Microsoft Teams, e ciò che si è detto nelle [sue chiamate](/docs/workspace-connections/video-calls#trascrizioni-delle-chiamate)) e scrive il post-mortem secondo la vostra traccia. Viene inserito come un modello.

La generazione richiede che l'IA sia attiva per il progetto, in **Impostazioni del progetto → IA → Funzionalità IA**, e un provider LLM: vedere [Provider LLM](/docs/ai/llm-provider). Richiede anche il ruolo Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore degli incidenti o Membro degli incidenti, oppure un ruolo personalizzato con il permesso Edit Incident: chi può scrivere il post-mortem può anche generarlo.

### Lasciare che OneUptime AI lo scriva quando un incidente viene risolto

Con **Scrivi una bozza di post-mortem quando un incidente viene risolto** attivo, OneUptime AI scrive una bozza del post-mortem ogni volta che un incidente viene risolto, la salva come nota e la pubblica nel feed dell'incidente perché il vostro team la rivegga. L'interruttore si trova in **Incidenti → IA → Impostazioni**, ed è attivo per i nuovi progetti.

- Non sostituisce mai una nota già scritta.
- Non scrive mai in un post-mortem già pubblicato, dove la bozza arriverebbe sulla pagina di stato senza revisione.
- Se il vostro team scrive o pubblica il post-mortem mentre la bozza è in preparazione, il post-mortem resta com'è. La bozza viene conservata nella sua [cronologia delle versioni](#cronologia-delle-versioni) come **Draft by OneUptime AI**, da leggere o ripristinare, e il feed dell'incidente lo segnala.
- Richiede che l'IA sia attiva per il progetto, e si ferma per la giornata non appena il progetto raggiunge i suoi limiti giornalieri di IA. Vedere [Post-mortem automatico](/docs/ai/ai-sre#post-mortem-automatico).
- Se la trascrizione della chiamata dell'incidente è ancora in arrivo quando l'incidente viene risolto, attende che OneUptime AI la legga, così che la bozza tenga conto di ciò che si è detto nella chiamata: fino a sei ore mentre il provider prepara la trascrizione. Vedere [Registrare e trascrivere ogni chiamata](/docs/workspace-connections/video-calls#registrare-e-trascrivere-ogni-chiamata).

#### Scegliere quali incidenti ricevono una bozza, e il suo modello

Senza regole, ogni incidente risolto riceve una bozza, secondo lo schema standard di OneUptime AI. Le **Regole post-mortem**, in **Altre impostazioni** nella stessa pagina, cambiano questo comportamento:

- Una regola corrisponde a **Tutti gli incidenti**, oppure a **Solo gli incidenti che soddisfano le condizioni** su monitor, gravità, label, label dei monitor, titolo e descrizione, come fa una regola IA.
- I suoi **Modelli** sono i modelli di post-mortem che la bozza può seguire. Senza alcun modello, la bozza segue lo schema standard; con uno, quel modello; con più di uno, quello che secondo OneUptime AI si adatta meglio all'incidente. Il post della bozza nel feed nomina il modello che ha seguito.
- Il suo **Provider LLM**, in **Altri campi**, è il provider con cui OneUptime AI scrive la bozza e ne sceglie il modello. Se non se ne sceglie nessuno, è il provider predefinito del progetto, altrimenti quello globale. Il post della bozza nel feed nomina il provider scelto da una regola, o quello usato al suo posto e perché. Vedere [Quale provider LLM usa una regola](/docs/ai/ai-sre#quale-provider-llm-usa-una-regola).
- Decide la prima regola abilitata che corrisponde all'incidente, partendo dall'alto dell'elenco: trascinare una regola per cambiarne la posizione. Un incidente a cui non corrisponde nessuna regola non riceve una bozza, e nessun incidente la riceve finché le regole non si possono leggere.
- **Scrivi una bozza di post-mortem quando un incidente viene risolto** resta l'unico interruttore che disattiva le bozze. Le regole decidono solo le bozze che OneUptime AI scrive da sé: **Generate with AI** offre ogni schema, qualunque cosa dicano.
- Creare, modificare e riordinare le regole richiede il ruolo Proprietario del progetto o Amministratore del progetto. Su OneUptime Cloud, i modelli richiedono il piano Growth: al di sotto, le regole decidono comunque quali incidenti ricevono una bozza, e ogni bozza segue lo schema standard.

## Pubblicarlo sulla vostra pagina di stato

Un post-mortem pubblicato è l'aggiornamento finale dell'incidente per i vostri clienti: la pagina di stato mostra la nota, evidenziata nella cronologia dell'incidente, con i suoi allegati da scaricare. Finché è pubblicato, anche ciò che il vostro team scrive arriva sulla pagina di stato, pochi secondi dopo una pausa nella digitazione.

:::steps
### Fare clic su Modifica pubblicazione

Nella scheda **Pubblicazione**, sotto il post-mortem, fate clic su **Modifica pubblicazione**. Il dialogo chiede tutto in un'unica pagina: **Allegati del postmortem**, poi **Pubblica nella pagina di stato**, che parte disattivato, quindi il post-mortem resta nel vostro team.

### Attivare Pubblica nella pagina di stato

Attivate **Pubblica nella pagina di stato**. Compaiono altri due campi: **Notifica agli iscritti**, attivo, e **Postmortem pubblicato il**, impostato su adesso.

### Decidere chi avvisare, e quando compare

Disattivate **Notifica agli iscritti** per pubblicare senza avvisare gli iscritti. Modificate **Postmortem pubblicato il** per mostrare un'altra ora accanto al post-mortem.

### Pubblicarlo

Fate clic su **Salva modifiche**. La scheda ora mostra **Postmortem visibile nella pagina di stato?**, **Notifica agli iscritti**, **Stato notifica iscritto** e **Postmortem pubblicato il**.
:::

Cosa decide se i clienti lo vedono, e se ne vengono a sapere:

- **L'incidente deve essere sulla pagina di stato.** Una pagina di stato mostra un post-mortem solo su un incidente che mostra: **Visibile sulla pagina di stato** attivo, e l'incidente non privato.
- **La nota deve dire qualcosa.** Un post-mortem pubblicato con la nota vuota non viene mostrato, e nessuno viene avvisato.
- **Gli iscritti vengono avvisati una volta**, la prima volta che la pagina di stato mostra il post-mortem. Salvarlo di nuovo, o modificarlo mentre è pubblicato, aggiorna la pagina senza avvisare nessuno. Toglierlo e pubblicarlo di nuovo li avvisa di nuovo. Uno pubblicato mentre il suo incidente è nascosto viene inviato quando l'incidente diventa visibile.
- **Notifica agli iscritti viene letto quando parte la notifica.** Attivarlo dopo la pubblicazione del post-mortem non invia nulla.

**Stato notifica iscritto** mostra se la notifica è partita, e offre **Riprova** se non è riuscita. Vedere [Il post-mortem](/docs/status-pages/subscribers#il-post-mortem) per ogni caso, e [Riprova e Reinvia](/docs/status-pages/subscribers#riprovare-e-inviare-di-nuovo).

**Postmortem pubblicato il** è anche il momento in cui il post-mortem conta come pubblicato per la misura **Tempo fino al post-mortem**: vedere [Misure pronte all'uso](/docs/incidents/settings#misurazioni-pronte).

## Seguire a che punto è ogni post-mortem

Il post-mortem di ogni incidente è in uno degli stati di post-mortem del progetto, mostrato sotto **Stato** in cima alla sua scheda **Post-mortem**. Un nuovo progetto ne ha quattro. Un post-mortem in **Non iniziato** o **Bozza** è ancora da fare; uno in **Completato** o **Non necessario** no:

| Stato | Cosa significa | Ancora da fare |
| --- | --- | --- |
| **Non iniziato** | Nessuno ha ancora scritto questo post-mortem. | Sì |
| **Bozza** | Il post-mortem è in fase di stesura. | Sì |
| **Completato** | Il post-mortem è scritto e concluso. | No |
| **Non necessario** | Questo incidente non ha bisogno di un post-mortem. | No |

### Come avanza un post-mortem

OneUptime sposta un post-mortem da solo in tre momenti:

- Il post-mortem di un nuovo incidente inizia in **Non iniziato**, oppure in **Bozza** quando l'incidente viene dichiarato con una nota, oppure in **Completato** quando quella nota viene pubblicata insieme.
- La prima nota di un post-mortem in **Non iniziato** lo sposta in **Bozza**, che qualcuno la scriva, applichi un modello o la stenda OneUptime AI.
- Pubblicarlo sulla pagina di stato lo sposta in **Completato**, a meno che non sia già fatto.

Non torna mai indietro: svuotare la nota, o togliere il post-mortem dalla pagina di stato, lascia il suo stato dov'è. Uno stato che qualcuno sceglie nello stesso salvataggio vale sempre.

### Spostarlo voi stessi

Fate clic sullo stato, nella pagina **Post-mortem** dell'incidente o nella sua riga dell'elenco dei post-mortem, e sceglietene uno sotto **Sposta il post-mortem in**. Il post-mortem si sposta subito. Spostare un post-mortem richiede i ruoli che lo scrivono, e chiunque possa leggere l'incidente vede a che punto è il suo post-mortem.

### Adattare gli stati al vostro processo

Se il vostro processo ha un passaggio suo, come una revisione, aggiungete uno stato apposta. Aprite **Incidenti → Impostazioni → Modelli e note → Stati del post-mortem**, fate clic su **Crea: Stato del post-mortem** e dategli un nome, come **In revisione**, un colore e una descrizione. Un nuovo stato va subito sopra **Completato**; trascinate uno stato per cambiarne la posizione. Su OneUptime Cloud, aggiungere o modificare uno stato richiede il piano **Growth** o superiore.

La posizione di uno stato decide come conta, mostrato sotto **Conta come**: sopra **Bozza**, **Non iniziato**; da **Bozza** in giù, **In corso**; da **Completato** in giù, **Fatto**, e non è più da fare. **In revisione**, in mezzo, è ancora da fare; **Non necessario**, sotto **Completato**, no.

**Non iniziato**, **Bozza** e **Completato** sono integrati, perché OneUptime vi sposta i post-mortem: potete rinominarli e cambiarne il colore, ma non eliminarli né archiviarli, e mantengono il loro ordine. Archiviate uno stato che non usate più dal menu **⋯** della sua riga: nessuno può più spostarvi un post-mortem, i post-mortem che contiene vi restano finché qualcuno non li sposta, e l'elenco filtra ancora in base a esso. **Stati post-mortem archiviati**, ripiegato sotto la tabella, li elenca, con **Annulla archiviazione** per riportarne indietro uno. Creare, modificare ed eliminare stati richiede il ruolo Proprietario del progetto, Amministratore del progetto o Amministratore degli incidenti, oppure un ruolo personalizzato con il permesso corrispondente sugli stati di post-mortem.

## Vedere tutti i post-mortem

**Incidenti → Post-mortem** elenca il post-mortem di ogni incidente del progetto, dal più recente, con le colonne **Incidente**, **Titolo**, **Stato del post-mortem**, **Gravità**, **Proprietari** e **Dichiarato**. **Visualizza** su una riga apre la pagina **Post-mortem** dell'incidente.

Sopra l'elenco, un riquadro per stato conta i post-mortem che contiene. Fate clic su un riquadro per elencare solo quelli, e di nuovo per elencarli tutti.

Filtrate l'elenco con i chip sopra di esso: **Proprietario**, una persona o un team; **Gravità**; **Stato del post-mortem**; **Stato incidente**; **Etichette**; e **Risorse interessate**. Per vedere quali post-mortem un team deve ancora per i vostri incidenti più gravi, scegliete il team sotto **Proprietario**, la gravità sotto **Gravità**, e **Non iniziato** e **Bozza** sotto **Stato del post-mortem**. I filtri restano nell'indirizzo della pagina, così potete salvare l'elenco nei preferiti o condividerlo.

Per cambiarne molti in una volta, selezionateli e aprite **Azioni di massa**: **Cambia stato del post-mortem** li sposta tutti in uno stesso stato, come **Non necessario** per gli incidenti che non ne hanno bisogno, e **Aggiungi proprietario** e **Rimuovi proprietario** cambiano chi ne è proprietario.

## Seguire le azioni da intraprendere

Le azioni da intraprendere di un post-mortem sono ciò che il vostro team farà perché l'incidente non si ripeta. Ognuna è un record sull'incidente, con un proprietario, una priorità, una data di scadenza e uno stato, così nessuna resta una riga della nota a cui nessuno dà seguito. La scheda **Azioni da intraprendere** si trova sotto la scheda **Post-mortem**, nella pagina **Post-mortem** dell'incidente.

- Per aggiungerne una, scrivetela nella riga sotto l'elenco e fate clic su **Aggiungi azione**.
- Per darle un proprietario, scegliete **Assegna a me** o **Assegna a qualcun altro** nel suo menu **⋯**.
- Per darle una data di scadenza, scegliete **Modifica azione** nel suo menu **⋯** e impostate la sua **Data di scadenza**. Un'azione aperta che ha superato la data di scadenza indica in rosso che è in ritardo.
- Per indicare quali contano di più, impostate la loro **Priorità** nella stessa finestra: **Alto**, **Medio** o **Basso**. È facoltativa.
- Per indicare dove viene seguito il lavoro, per esempio in un ticket di Jira o ServiceNow, mettete il suo indirizzo in **Collegamento**, nella stessa finestra. L'azione lo mostra allora come un collegamento, che si apre in una nuova scheda. [Un flusso di lavoro può compilarlo](#tenere-aggiornati-jira-o-servicenow).
- Per chiuderne una, spuntate la sua casella quando è fatta. **Segna come «Non verrà fatta»** nel suo menu **⋯** la chiude quando il team decide di non farla, e **Riapri** la riapre. Ogni azione chiusa indica chi l'ha chiusa e quando.

La scheda indica quante sono fatte, senza contare quelle segnate come **Non verrà fatta**. L'aggiunta, la chiusura e la riassegnazione di un'azione vengono registrate nel feed dell'incidente.

### Seguire le azioni elencate nella nota

La bozza di OneUptime AI e ogni modello di post-mortem terminano con una sezione di azioni da intraprendere: una checklist, oppure una tabella con le colonne `Owner`, `Priority` e `Due Date`. Quando la nota ne ha una, la scheda nomina le voci che l'incidente non segue ancora, con un pulsante per seguirle tutte. Ognuna diventa un'azione da intraprendere:

- una casella spuntata viene registrata come fatta;
- una scadenza che la nota scrive come data, per esempio 2026-11-20, diventa la sua data di scadenza, nel vostro fuso orario;
- una priorità `High`, `Medium` o `Low` diventa la sua priorità, e il primo collegamento che contiene diventa il suo collegamento;
- una voce già seguita, in base al titolo, viene tralasciata, quindi seguirle di nuovo non aggiunge nulla.

L'intestazione della sezione può essere `Action Items`, `Follow-ups`, `Next Steps` o `How We Prevent It`, oppure le stesse parole in un'altra delle lingue della dashboard.

### Trasformare un'azione in una pull request, un test o un monitor

Ogni azione aperta può diventare ciò che chiede, dal suo menu **⋯**:

| Azione | Cosa succede |
| --- | --- |
| **Apri una pull request con l'IA** | OneUptime AI apporta la modifica in un repository che scegliete voi e apre una pull request da rivedere. L'incidente e il suo post-mortem accompagnano la richiesta. |
| **Scrivi un test con l'IA** | OneUptime AI scrive un test che avrebbe intercettato l'incidente, nel framework di test del repository stesso, e apre una pull request che lo contiene. |
| **Crea monitor** | **Crea monitor** si apre con il nome dell'azione. Una volta creato il monitor, l'azione lo nomina ed è fatta. |

L'azione mostra poi cosa è diventata: la fase della sua attività, come **Attività in corso** o **Pull request aperta**, con un link all'attività in [Codice](/docs/ai/ai-agent), e la sua pull request; oppure il monitor. Quando la pull request viene unita, l'azione è fatta da sé, e il feed dell'incidente lo indica.

Le due azioni con l'IA richiedono che l'IA sia attiva per il progetto e un repository in cui OneUptime AI possa lavorare. Se non ce n'è nessuno collegato, il menu offre invece **Collega un repository**. Per chiederle serve ciò che serve per chiedere qualcosa in Codice, più il permesso di modificare l'azione.

Per un incidente privato, l'attività e la sua pull request le legge solo chi può leggere l'incidente. La richiesta nomina l'incidente solo con il suo numero e chiede a OneUptime AI di lasciarlo fuori dalla pull request, che legge chiunque abbia accesso al repository.

### Vedere tutte le azioni da intraprendere

**Incidenti → Azioni da intraprendere** elenca le azioni da intraprendere di tutti i post-mortem del progetto, dalla scadenza più vicina, con l'incidente, il proprietario, la priorità, la data di scadenza, lo stato e il collegamento di ciascuna. Fate clic sulla colonna **Priorità** per portare in cima le più importanti. Filtrate l'elenco per **Stato**, **Proprietario**, **Priorità** e **Data di scadenza**, e **Visualizza** su una riga apre la pagina **Post-mortem** dell'incidente.

Per leggere le azioni da intraprendere serve ciò che serve per leggere l'incidente. Aggiungerle, modificarle ed eliminarle richiede il ruolo Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore degli incidenti o Membro degli incidenti, oppure un ruolo personalizzato con il permesso corrispondente sulle azioni da intraprendere. Come l'incidente, le azioni da intraprendere di un incidente privato sono visibili solo ai suoi utenti proprietari, ai membri dei suoi team proprietari, agli Amministratori del progetto e ai Proprietari del progetto.

### Tenere aggiornati Jira o ServiceNow

Se il vostro team segue il lavoro in un altro strumento, un [flusso di lavoro](/docs/workflows/index) vi apre un ticket per ogni azione e mette l'indirizzo del ticket nel suo **Collegamento**. OneUptime non ha una sincronizzazione propria: nulla ne esce se non lo invia un flusso di lavoro che attivate voi.

Per Jira, partite da due modelli, sotto **Jira** nella finestra **Crea un flusso di lavoro**:

- **Create a Jira issue when a postmortem action item is added** apre un ticket per ogni nuova azione.
- **Close the postmortem action item when its Jira issue is done** chiude l'azione in OneUptime quando il lavoro è finito in Jira.

[Modelli per le azioni da intraprendere](/docs/integrations/jira#modelli-per-le-azioni-da-intraprendere) dice che cosa serve a ciascuno.

Per ServiceNow, o qualsiasi altro strumento con un'API, costruite il flusso di lavoro con tre blocchi:

1. Il trigger **Alla creazione: Azione di post-mortem**. Sotto **Campi da passare**, fate clic su **Aggiungi campo** e scegliete ciò che serve al ticket, come **Descrizione** e **Priorità**.
2. Un blocco **Chiamata API POST (JSON)** che crea il ticket, come [ServiceNow](/docs/integrations/servicenow#creare-il-record) mostra per un incidente. Impostate il suo **Identifier** su `create-ticket`.
3. Un blocco **Aggiorna: Azione di post-mortem (un record)** che riscrive l'indirizzo del ticket. Impostate la sua **Query** su `{"_id": "{{local.components.incident-postmortem-action-item-on-create-1.returnValues.model._id}}"}`, e i suoi **Dati (oggetto JSON)** su:

   ```json
   {
     "link": "https://your-instance.service-now.com/incident.do?sys_id={{local.components.create-ticket.returnValues.response-body.result.sys_id}}"
   }
   ```

Per chiudere l'azione dall'altro strumento, fategli chiamare un secondo flusso di lavoro con un trigger **Webhook**, che trova l'azione dal suo `link`, come fa il secondo modello Jira.

Nessun flusso di lavoro parte per le azioni da intraprendere di un incidente privato, quindi restano in OneUptime.

## Post-mortem degli episodi

Anche un episodio di incidenti ha una pagina **Post-mortem**, sotto **Indagine**: un unico resoconto per tutti gli incidenti dell'episodio. Fate clic su **Modifica post mortem** per scriverlo, e su **Salva modifiche** per salvarlo: il post-mortem di un episodio si scrive in un dialogo, non insieme, e non ha commenti né cronologia delle versioni. **Applica modello** e **Generate with AI**, nella sua scheda, aprono quel dialogo con il post-mortem già compilato, da leggere e modificare prima di salvarlo, e l'IA legge l'episodio e i suoi incidenti membri.

Il post-mortem di un episodio è solo la nota: non ha allegati, e nessuna pagina di stato lo mostra. OneUptime AI non ne scrive uno da solo quando un episodio viene risolto. Generarlo richiede il ruolo Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore degli incidenti o Membro degli incidenti, oppure un ruolo personalizzato con il permesso Edit Incident Episode. Non ha nemmeno uno stato, e l'elenco dei post-mortem non lo include.

Gli avvisi e gli eventi di manutenzione non hanno un post-mortem.

## Tramite l'API

Un post-mortem è un insieme di campi dell'incidente, letti e scritti tramite `/api/incident` come il resto dell'incidente:

| Campo | Cos'è |
| --- | --- |
| `postmortemNote` | Ciò che dice il post-mortem, in Markdown, come il vostro team l'ha scritto per ultimo. |
| `showPostmortemOnStatusPage` | Se il post-mortem è pubblicato sulle vostre pagine di stato. Parte da `false`. |
| `notifySubscribersOnPostmortemPublished` | Se gli iscritti vengono avvisati quando viene pubblicato. Parte da `true`. |
| `postmortemPostedAt` | L'ora che la pagina di stato mostra accanto. |
| `postmortemStatusId` | Lo stato del post-mortem: uno degli stati del progetto, in `/api/incident-postmortem-status`. |

Una `postmortemNote` scritta tramite l'API viene unita al post-mortem che il vostro team sta scrivendo: ogni editor aperto la mostra subito, e le modifiche non ancora nella nota vengono conservate. Il feed dell'incidente la registra subito.

Scrivere `showPostmortemOnStatusPage` come `true` su una `postmortemNote` già scritta pubblica il post-mortem, come fa **Modifica pubblicazione**. Sposta anche il post-mortem in **Completato**, a meno che la stessa scrittura non imposti `postmortemStatusId`.

I commenti di un post-mortem sono record a sé, in `/api/incident-postmortem-comment`: ciascuno con il suo `incidentId`, la sua `note`, il `threadId` del commento a cui risponde, il `quotedText` su cui è stato lasciato, i `mentionedUserIds` che avvisa e, sul commento che apre un thread, `isResolved`. Le sue versioni sono in `/api/incident-postmortem-version`: ciascuna con i suoi `incidentId`, `markdown`, `name` e `kind` (`Saved`, `EditingSession` o `BeforeReplace`). Una versione che create conserva il post-mortem com'è in quel momento, qualunque `markdown` inviate.

Le azioni da intraprendere di un post-mortem sono record a sé, in `/api/incident-postmortem-action-item`: ciascuna con i suoi `incidentId`, `title`, `description`, `ownerUserId`, `priority` (`High`, `Medium` o `Low`), `dueDate`, `link` (un indirizzo `http` o `https`) e `status` (`Open`, `Done` o `WontDo`). I flussi di lavoro possono partire quando una di esse viene creata, modificata o eliminata. Un flusso di lavoro può anche impostare questi campi.

## Risoluzione dei problemi

:::details Il post-mortem indica Offline o Non salvata
**Offline** significa che la pagina ha perso la connessione a OneUptime. Continuate a scrivere: le vostre modifiche restano sulla pagina e vengono inviate quando la connessione torna: a quel punto la pagina indica di nuovo **Salvato**. **Non salvata** significa che OneUptime non ha conservato le vostre ultime modifiche: non potete più modificare il post-mortem, oppure è troppo grande per essere conservato, e il suo tooltip indica quale dei due casi. Prima di lasciare la pagina, copiate ciò che avete scritto con **Copia come Markdown**. Un post-mortem troppo grande per essere conservato si salva di nuovo non appena ne rimuovete una parte.
:::

:::details Applica modello non compare nella scheda
Il progetto non ha ancora un modello di post-mortem, oppure il vostro ruolo non può leggerli. Createne uno in **Incidenti → Impostazioni → Modelli e note → Modelli post-mortem**. Su OneUptime Cloud, i modelli richiedono il piano Growth.
:::

:::details Generate with AI dice che l'IA è disattivata, o che vi manca il permesso
Attivate l'IA in **Impostazioni del progetto → IA → Funzionalità IA**. La generazione richiede il ruolo Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore degli incidenti o Membro degli incidenti, oppure un ruolo personalizzato con il permesso Edit Incident.
:::

:::details Il post-mortem non è sulla pagina di stato
Controllate tre cose: **Pubblica nella pagina di stato** è attivo, la nota non è vuota, e l'incidente è mostrato sulla pagina di stato (**Visibile sulla pagina di stato** attivo, e non privato).
:::

:::details Gli iscritti non sono stati avvisati del post-mortem
**Notifica agli iscritti** era disattivato alla pubblicazione, oppure l'incidente è nascosto: in quel caso viene inviato appena l'incidente diventa visibile. **Stato notifica iscritto** nella scheda indica quale.
:::

:::details Non è comparsa alcuna bozza dell'IA quando l'incidente è stato risolto
L'incidente aveva già una nota, il post-mortem era già pubblicato, nessuna regola post-mortem gli corrispondeva, oppure **Scrivi una bozza di post-mortem quando un incidente viene risolto** è disattivato. L'IA deve essere attiva per il progetto, e il progetto non deve aver raggiunto i suoi limiti giornalieri di IA. Se la trascrizione della chiamata dell'incidente è in arrivo, la bozza arriva una volta che OneUptime AI l'ha letta.
:::

:::details Lo stato di un post-mortem non si è spostato quando è stata scritta la sua nota
Solo un post-mortem in **Non iniziato**, o in uno stato vostro sopra **Bozza**, avanza da solo, alla sua prima nota. Uno già in corso o fatto resta dov'è, come uno stato che qualcuno ha scelto nello stesso salvataggio. Spostatelo voi stessi dal suo stato: vedere [Spostarlo voi stessi](#spostarlo-voi-stessi).
:::

## Passaggi successivi

:::cards
- [Panoramica degli incidenti](/docs/incidents/index): Le altre pagine dell'incidente, dalla dichiarazione alla risoluzione.
- [Impostazioni e automazione degli incidenti](/docs/incidents/settings): I modelli di post-mortem e la misura del tempo fino al post-mortem.
- [Iscritti e annunci](/docs/status-pages/subscribers): Tutto ciò che una pagina di stato comunica ai suoi iscritti.
- [AI SRE](/docs/ai/ai-sre): Cosa fa OneUptime AI da solo dopo un incidente.
:::
