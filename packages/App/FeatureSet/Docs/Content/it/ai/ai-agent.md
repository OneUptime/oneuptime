# Codice

Codice è il posto in cui chiedi a OneUptime AI di lavorare nei tuoi repository, come chiederesti a un agente di programmazione: correggere un bug, scrivere test, spiegare il codice, fare una modifica. Si apre sulla casella in cui chiedi, con il repository e il branch scelti al suo interno e tutte le attività sotto; la pagina di un'attività è una conversazione in cui puoi rispondere. OneUptime avvia anche attività da solo, a partire da eccezioni, tracce e indagini. Un [Runner](/docs/runbooks/agents) clona il repository, scrive la modifica su un nuovo branch, la compila e la testa, e apre una pull request. Una persona rivede e unisce ognuna: il Runner può fare il push di branch e aprire pull request, nient'altro.

:::cards
- [Chiedere all'IA in un repository](#chiedere-allia-in-un-repository): Una richiesta con parole tue, con il contesto che le serve.
- [La conversazione di un'attività](#la-conversazione-di-unattività): Cosa ha fatto l'IA, cosa ha modificato, e la tua risposta.
- [Come funziona un'esecuzione di correzione](#come-funziona-unesecuzione-di-correzione): Da un clic a una pull request, passo dopo passo.
- [Dove partono le attività di correzione](#dove-partono-le-attività-di-correzione): Le attività che OneUptime avvia, e cosa fa ogni pull request.
- [Telemetria di produzione in una correzione](#telemetria-di-produzione-in-una-correzione): Cosa legge una correzione dalla produzione mentre scrive la modifica.
- [Revisione di produzione delle pull request](#revisione-di-produzione-delle-pull-request): Cosa dice la produzione del codice che cambia ogni pull request.
- [Collegare un repository](#collegare-un-repository): GitHub, GitLab, Forgejo o Gitea, o qualsiasi server Git.
- [Prima di iniziare](#prima-di-iniziare): Un modello, un repository collegato e un Runner.
- [Quando una correzione non riesce](#quando-una-correzione-non-riesce): Cosa succede a un'esecuzione che va in errore, si blocca o resta in attesa.
:::

> [!TIP]
> Puoi avviarla anche da GitHub. Menziona la GitHub App di OneUptime in una issue o in una pull request e implementa, rivede o revisiona direttamente lì: vedi [GitHub App](/docs/ai/github-app). È lo stesso agente, lo stesso Runner e gli stessi limiti; cambia solo il trigger.

## Chiedere all'IA in un repository

:::steps
### Apri Codice

Apri **Prodotti → Codice**. Si apre su **Cosa deve fare l'IA?**: la casella in cui chiedi, con tutte le attività sotto, le più recenti per prime; filtrale in base a come stanno, ogni filtro con il suo conteggio, o cercale per titolo o numero. Se non c'è ancora nessun repository, offre invece **Connetti GitHub**, con sotto GitLab, Forgejo o Gitea e qualsiasi server Git (vedi [Collegare un repository](#collegare-un-repository)). **Repository**, nel suo menu laterale, elenca i repository in cui l'IA può lavorare, e raccoglie sotto **Non connesso** quelli che OneUptime non raggiunge più. La pagina di ogni repository ha la stessa casella per quel repository. In entrambe le pagine puoi spuntare le attività non riuscite o fermate, nei repository in cui puoi chiedere all'IA, e riprovarle tutte con **Riprova selezionate**; un'attività che non si può riprovare dice perché.

### Scegli il repository e il branch

La casella parte dal repository che hai scelto l'ultima volta. Scegline un altro nella sua riga in basso e, accanto, il branch da cui parte l'attività: il branch principale del repository, segnato come **Predefinito**, finché non ne scegli un altro. L'IA crea il suo branch da quello che scegli e apre la sua pull request verso di esso.

### Di' cosa vuoi

Scrivi la modifica, il bug o la domanda con parole tue. Finché non è stato chiesto nulla, Codice ne suggerisce alcune sotto **Prova a chiedere**.

### Aggiungi contesto

Fai clic su **Aggiungi contesto** per dare all'IA ciò che le serve: un file o una cartella del repository, una nota, un collegamento o un record del progetto. OneUptime legge ogni record quando invii la richiesta, con i tuoi permessi, e conserva ciò che l'IA ha ricevuto.

### Avvia l'attività

Fai clic su **Avvia attività**, oppure premi Invio. Si apre la pagina dell'attività, e il lavoro dell'IA vi compare man mano che avviene.
:::

| Contesto | Cosa riceve l'IA |
| --- | --- |
| **File o cartella** | Un percorso nel repository, che l'IA legge per primo. |
| **Nota** | Testo che incolli: un errore, una specifica, una riga di log. |
| **Collegamento** | Un indirizzo web, come riferimento. |
| **Incidente** o **Avviso** | Il suo stato, la descrizione e la causa principale, così come sono quando invii la richiesta. |
| **Eccezione** | Il suo messaggio e lo stack trace. |
| **Monitor** | Il suo tipo, lo stato e la descrizione. |
| **Traccia** | I suoi span: nomi, tempi ed errori. |
| **Log** | Le ultime 20 righe di log che contengono la tua ricerca, dell'ultima ora, dell'ultimo giorno o dell'ultima settimana. |
| **Profilo di prestazioni** | Dove va il tempo di una funzione nei profili del suo servizio: chi la chiama, cosa chiama e le sue righe più calde. |

Una richiesta porta al massimo 10 elementi di contesto. Token, chiavi, password, indirizzi email, numeri di telefono e numeri di previdenza sociale in ciò che OneUptime legge vengono oscurati prima che l'IA li veda, come ovunque OneUptime AI legga i tuoi dati.

## La conversazione di un'attività

La pagina di un'attività è una conversazione: cosa è stato chiesto e il contesto aggiunto, poi il turno dell'IA – i passi che compie mentre li compie (i file che ha letto e modificato, cosa ha cercato, i comandi che ha eseguito), la sua risposta, i file che ha modificato con il loro diff, e la pull request. In cima alla pagina si vede dove lavora l'attività (il suo repository e il branch da cui è partita), quanti file e righe ha modificato, per quanto tempo l'IA ci ha lavorato, con un pulsante per la sua pull request, e a che punto è l'attività:

| Stato | Cosa significa |
| --- | --- |
| **In coda** | Aspetta che un Runner la prenda. |
| **Nuovo tentativo** | Un turno che l'IA riprova da sola dice quale tentativo viene dopo e quando; **Riprova ora** lo avvia subito. |
| **In corso…** | L'IA ci sta lavorando. **Ferma** la ferma; ciò che ha già inviato con il push resta sul branch. |
| **In attesa di te** | L'IA ha fatto una domanda. Rispondi nella casella qui sotto. |
| **Fatto** | L'IA ha finito: la sua risposta, e la pull request se ha modificato il codice. |
| **Non riuscito** | Il turno non è riuscito a finire, e dice perché, e dopo quanti tentativi quando l'IA lo ha riprovato da sola. **Riprova** chiede di nuovo la stessa cosa. Una correzione avviata da OneUptime viene richiesta di nuovo con ciò da cui era partita, a meno che non abbia forse già fatto il push di un branch o aperto una pull request: allora il turno lo dice al suo posto. |
| **Arrestato** | Qualcuno l'ha fermata. **Riprova** chiede di nuovo la stessa cosa. |

Per continuare, scrivi nella casella in fondo, che resta visibile mentre la conversazione scorre: rispondi all'IA, aggiungi contesto o chiedi modifiche. Ogni risposta è il turno successivo della stessa attività: lavora sullo stesso branch e fa il push nella stessa pull request finché è aperta. Un'attività fa un turno alla volta, quindi la casella aspetta mentre l'IA lavora. Il **Log** di ogni turno è la registrazione fedele di ciò che ha fatto. In un'attività con più di un turno, un selettore in cima alla pagina **Log** passa da un turno all'altro. Un'attività con più di 200 turni mostra il primo turno e i 199 più recenti, con una linea in mezzo che dice quanti turni precedenti non sono mostrati. In cima alla pagina si contano comunque tutti i turni. **Mostra turni precedenti**, sotto quella linea, mostra i 50 turni prima di quelli mostrati, ogni volta che lo premi, e anche il selettore della pagina **Log** li elenca. Un'attività si apre dall'inizio; finché il suo turno più recente non è in vista, **Vai al più recente** sopra la casella ti ci porta.

Chi può leggere un repository ne legge le attività. Chiedere all'IA, rispondere e fermare un'attività richiedono il permesso di modificare il repository, e così vedere il diff di una modifica: tutti gli altri vedono quali file sono cambiati. Anche le attività che OneUptime avvia da solo (sotto) sono nel loro repository, come conversazioni in cui puoi rispondere.

Un'attività su un incidente o un avviso privato, avviata dalla sua indagine o da una delle sue correzioni, la legge, con le sue risposte e la sua pull request, solo chi può leggere il record e, una volta eliminato il record, solo i Proprietari del progetto e gli Amministratori del progetto. Un'attività su un'eccezione, su un insight IA oppure sui log, sulle tracce o sulle prestazioni di un servizio la legge chi può leggere il servizio o l'altra risorsa di cui si tratta e, una volta eliminati l'eccezione o l'insight, solo i Proprietari del progetto e gli Amministratori del progetto. Lo stesso vale per un'attività la cui richiesta o le cui risposte portano un'eccezione, un monitor oppure i log o un profilo di prestazioni di un servizio. Ciò che OneUptime AI fa in seguito sulla pull request di una di queste attività, come una review o una revisione, lo leggono le stesse persone. Per tutti gli altri, gli elenchi, i filtri, le ricerche e i conteggi del repository la lasciano fuori. Vedi [Incidenti, avvisi ed episodi privati](/docs/permissions/index#incidenti-avvisi-ed-episodi-privati).

Lo stesso vale per un'attività che contiene un incidente o un avviso privato: una chiesta con esso come contesto, una a cui una risposta lo ha aggiunto e l'attività di un'azione da intraprendere di un post-mortem. Un'attività che ne contiene diversi la legge solo chi può leggerli tutti. La finestra di dialogo che aggiunge un incidente o un avviso a una richiesta lo dice.

## Come funziona un'esecuzione di correzione

```mermaid title="Da un clic a una pull request"
flowchart TB
    S["Una richiesta, un<br/>pulsante o un<br/>trigger"] --> Q["Un'attività di<br/>correzione entra<br/>in coda"]
    Q --> R["Il Runner del<br/>repository la prende"]
    R --> C["Clona il repository<br/>e crea un branch"]
    C --> A["L'agente di codice<br/>scrive la modifica"]
    A -->|"su un tuo Runner"| V["Compila e testa<br/>la modifica come<br/>dice AGENTS.md"]
    V -->|"un errore"| A
    V --> P["Commit, push e<br/>apertura di una<br/>pull request"]
    A -->|"sul Runner globale"| P
    P --> H["Una persona la rivede<br/>e ne fa il merge"]
```

1. Fai clic su **Avvia attività** in Codice, o su **Correggi con l'IA** su un'eccezione non risolta, oppure un altro pulsante o trigger avvia un'attività (vedi [Dove partono le attività di correzione](#dove-partono-le-attività-di-correzione)).
2. L'attività entra in coda sul suo repository, e il Runner su cui lavora il repository la prende: quello che sceglie, altrimenti il Runner predefinito del progetto, altrimenti un Runner globale (vedi [Scegli il Runner del repository](#scegli-il-runner-del-repository)).
3. Il Runner recupera il contesto dell'attività. Per una richiesta, sono le sue parole, il contesto aggiunto e la conversazione fin lì; per un'eccezione, il tipo, il messaggio e lo stack trace.
4. Clona il repository in un proprio spazio di lavoro e crea un branch. Una correzione di un'eccezione si chiama `oneuptime-fix-exception-` seguito dai primi caratteri dell'id dell'esecuzione. Una richiesta parte dal branch scelto quando è stata fatta, e la sua pull request si apre verso di esso. Una risposta lavora invece sul branch della pull request aperta dell'attività.
5. Un agente di codice, alimentato dal provider LLM del tuo progetto, legge il codice e scrive la modifica. Il server OneUptime effettua le chiamate al LLM, quindi il Runner non possiede mai la chiave API del tuo provider, e ogni chiamata viene misurata ed elencata nei log dell'IA. Una correzione di un'eccezione, di una traccia lenta o di un incidente legge anche i dati di produzione mentre lavora: le eccezioni, le tracce, i log e le metriche dei servizi del repository (vedi [Telemetria di produzione in una correzione](#telemetria-di-produzione-in-una-correzione)).
6. Su un Runner tuo, l'agente di codice compila e testa la sua modifica come dice l'`AGENTS.md` del repository prima che venga fatto qualsiasi commit, e ripara ciò che fallisce (vedi [Verifica prima della pull request](#verifica-prima-della-pull-request)).
7. Il Runner fa il commit, il push del branch, apre la pull request (per una richiesta, solo se ha modificato il codice) ed elimina lo spazio di lavoro.

La pagina da cui è stata avviata l'attività ne mostra lo stato in tempo reale. Ogni attività è elencata nel suo repository, in **Prodotti → Codice**: la sua pagina è la sua conversazione, e il **Log** di ogni turno ha una riga per ogni chiamata al LLM, per ogni file che il Runner ha letto o scritto e per ogni comando che ha eseguito.

Un'esecuzione fa tutte le chiamate al LLM e le query sulla telemetria di produzione di cui il suo lavoro ha bisogno, entro il suo limite di tempo: 120 minuti, a meno che il progetto non ne imposti uno proprio. Il progetto può contenere di più ogni esecuzione in **Limiti per esecuzione**, sotto **Altre impostazioni** in **Impostazioni del progetto → IA → Funzionalità IA**; un'esecuzione che raggiunge un limite termina con un riepilogo del lavoro svolto fin lì. Un Runner precedente a questa release ferma ancora un'esecuzione a 40 chiamate al LLM e 100.000 token di output: aggiornalo per eliminare questi limiti. Le esecuzioni di correzione contano anche per i limiti giornalieri di IA del progetto, quando il progetto li imposta.

## Dove partono le attività di correzione

| Dove | Clic | La pull request |
| --- | --- | --- |
| La pagina **Correggi con l'IA** di un'eccezione | **Correggi con l'IA** | Corregge il bug dietro l'eccezione. Per un errore previsto, come un input non valido, gestisce invece meglio l'errore: toglie i dati utente dal messaggio, convalida l'input prima e contrassegna l'errore come gestito, senza cambiare il comportamento. |
| **Altre attività di IA** nella pagina **Correggi con l'IA** di un'eccezione | **Avvia** su **Scrivi un test di regressione** | Aggiunge un test che riproduce l'eccezione e fallisce finché il bug non è corretto. |
| **Altre attività di IA** nella pagina **Correggi con l'IA** di un'eccezione | **Avvia** su **Correggi il codice** o **Gestisci meglio l'errore** | Il tipo di correzione che **Correggi con l'IA** non fa per l'eccezione. |
| Il passaggio **Rimedio** della scheda **OneUptime AI** di un incidente o di un avviso | **Apri la pull request di correzione** | Corregge la causa principale pubblicata dall'indagine (vedi [Correzioni di codice automatiche dalle indagini](#correzioni-di-codice-automatiche-dalle-indagini)). |
| Una traccia che vale la pena correggere | **Velocizza con l'IA** | Corregge lo schema lento indicato dal pulsante, come una query N+1 o chiamate che potrebbero procedere in parallelo. |
| La pagina **Log** di un servizio | **Migliora i log** | Rende i log del servizio strutturati, con la severità giusta e collegati alle sue tracce, senza cambiare il comportamento. |
| La pagina **Tracce** di un servizio | **Migliora il tracciamento** | Aggiunge span e attributi dove manca il tracing del servizio, senza cambiare il comportamento. |
| Una funzione in **Profili** | **Correggi con l'IA** | Fa svolgere alla funzione lo stesso lavoro con meno tempo o memoria, con il suo profilo come prova. |

Questi pulsanti compaiono solo dove possono avviare un'attività. Con l'IA disattivata per il progetto, non ne compare nessuno e il menu laterale di un'eccezione non ha **Correggi con l'IA**. **Migliora i log** e **Migliora il tracciamento** compaiono appena è collegato un repository e niente impedisce all'IA di lavorarci (come il piano, i crediti IA esauriti o nessun Runner online), e **Velocizza con l'IA** solo su una traccia che vale la pena correggere (vedere [Esploratore tracce](/docs/telemetry/traces-explorer)). Il pulsante **Correggi con l'IA** di una funzione compare solo sul codice proprio dell'applicazione che occupa almeno il 5% del tempo o della memoria del profilo, o la cui quota è cresciuta di 3 punti o più rispetto alla finestra con cui è confrontata (vedete [Profili](/docs/telemetry/profiles)).

**Apri la pull request di correzione**, **Velocizza con l'IA**, **Migliora i log** e **Migliora il tracciamento** avviano un'attività a tuo nome, quindi ognuno lavora solo in un repository che puoi usare in Code: uno che puoi leggere e in cui puoi chiedere a OneUptime AI di lavorare, il che richiede il permesso di modificarlo. Se non puoi usare nessuno dei repository collegati, questi pulsanti non ti vengono offerti. Con più repository tuoi collegati e nessuno abbinato al monitor dell'incidente o dell'avviso, al servizio o al codice della traccia, o al servizio, il pulsante chiede prima quale repository contiene il codice, e offre solo i tuoi. L'attività resta in quel repository, anche se i repository cambiano prima che parta. Le pull request di correzione che OneUptime AI apre da sola (vedi sotto) lavorano invece nei repository consentiti dalle loro regole IA.

Per aprire la pagina **Correggi con l'IA** di un'eccezione, apri l'eccezione in **Prodotti → Osservabilità → Eccezioni** e scegli **Correggi con l'IA** nel suo menu laterale. Un'eccezione risolta o archiviata deve prima essere contrassegnata come non risolta.

OneUptime AI avvia anche attività di correzione da solo: da un'indagine che trova una modifica al codice, da una che termina senza conclusioni perché mancava telemetria, e dagli Insight IA su eccezioni e tracce lente. Ognuna ha il suo interruttore; vedi [Correzioni di codice automatiche](/docs/ai/ai-sre#correzioni-automatiche-del-codice).

## Telemetria di produzione in una correzione

OneUptime conserva ciò che il tuo codice fa in produzione, quindi una correzione non deve basarsi solo su uno stack trace. Mentre l'agente di codice lavora, può interrogare la telemetria di produzione dei servizi del repository:

| Cosa legge | A cosa serve |
| --- | --- |
| **Eccezioni** | I gruppi di eccezioni sollevate in determinati file o in una funzione: quanto spesso negli ultimi giorni, da quale versione, e la traccia di un'occorrenza recente. |
| **Tracce** | Il profilo di latenza e di errori di un endpoint o di un'operazione, e gli span di una traccia. |
| **Log** | Le righe di log di un servizio, per periodo, severità, testo o traccia. |
| **Metriche** | Una metrica che un servizio invia, nel tempo; senza un nome, le metriche che invia. |
| **Incidenti** | Gli incidenti che hanno colpito i servizi, o per cui è stata aperta una correzione OneUptime in questo repository, con la loro causa principale e il loro post-mortem. |
| **Deploy** | I deploy recenti e le altre modifiche dei servizi, ognuno con il verdetto di OneUptime sul fatto che abbia danneggiato o meno il suo servizio. |

| Attività | Cosa controlla |
| --- | --- |
| **Correggi con l'IA** su un'eccezione | Quanto spesso viene sollevata ora e da quale versione, i log e la traccia di un'occorrenza. |
| **Velocizza con l'IA** | Quanto traffico riceve e quanto è lenta l'operazione su tutte le sue tracce, non solo su quella analizzata. Non cambia nulla quando l'operazione non è più lenta. |
| **Apri la pull request di correzione**, e le correzioni aperte automaticamente dalle indagini | I deploy precedenti all'incidente, i suoi errori, i log e le operazioni lente, e se la causa si era già presentata in passato. |
| `@oneuptime review` da GitHub | Cosa dice la produzione sul codice modificato (vedi [Review con contesto di produzione](/docs/ai/github-app#review-con-contesto-di-produzione)). |

La descrizione della pull request dice cosa ha interrogato l'agente e cosa ne è emerso. Le altre attività, come i test di regressione e i miglioramenti dei log o del tracciamento, non interrogano la produzione.

Cosa può leggere l'agente lo decide il server OneUptime, in base all'attività stessa:

- **Sola lettura.** Le query vengono eseguite sul server OneUptime, mai sul Runner, che non possiede alcuna credenziale per leggere la telemetria. Niente di ciò che fanno può modificare il tuo progetto.
- **Questo progetto, e solo i servizi di questo repository.** Non sei tu ad associarli: sono i servizi per cui OneUptime trova questo repository, nello stesso modo in cui trova il repository di una correzione - gli stack trace delle loro eccezioni passano per i suoi file, hanno il suo stesso nome, oppure è l'unico repository del progetto. La telemetria di un altro servizio non si può leggere.
- **Nessun incidente privato**, e token, chiavi, password, indirizzi email, numeri di telefono e numeri di previdenza sociale vengono oscurati prima che l'agente veda un risultato, come ovunque OneUptime AI legga i tuoi dati.
- **Ciò che tutti possono leggere.** Ciò che l'agente trova finisce in una pull request, che possono leggere persone esterne ai tuoi ruoli di OneUptime. Dove un team, un ruolo personalizzato o una chiave API legge servizi o incidenti solo in base al proprietario o all'etichetta, l'agente esclude quelli che un proprietario o un'etichetta mette da parte, a meno che il suo compito non li riguardi.
- **Limitato.** Dal limite di tempo dell'esecuzione e da **Chiamate agli strumenti per esecuzione**, quando il progetto lo imposta: ogni query è una chiamata a uno strumento.

Quando nessun servizio corrisponde al repository, l'attività viene eseguita senza telemetria di produzione, come prima.

## Revisione di produzione delle pull request

OneUptime sa cosa fa il tuo codice in produzione, quindi può rivedere una pull request con ciò che nessuno vede leggendo il diff. Attiva **Rivedi le pull request rispetto alla produzione**, in **Altre impostazioni** nella pagina **Impostazioni** di un repository in Codice, e ogni pull request che qualcuno con accesso in scrittura apre o aggiorna riceve un commento che dice cosa mostra la produzione del codice che cambia. Il commento viene modificato sul posto a ogni push, e la pagina **Revisioni di produzione** del repository in Codice conserva ogni revisione, con **Rivedi di nuovo**.

Funziona nei repository GitHub, GitLab, Forgejo e Gitea. GitHub avvisa OneUptime quando una pull request si apre o cambia; un repository GitLab, Forgejo o Gitea viene letto ogni minuto, con il suo token di accesso, per trovare le pull request che sono cambiate. Su GitLab ogni parola è quella di GitLab: una merge request, e l'interruttore si chiama **Rivedi le merge request rispetto alla produzione**.

| Cosa legge | Del codice che la pull request cambia |
| --- | --- |
| **Eccezioni** | Le eccezioni sollevate nelle righe, funzioni e file modificati negli ultimi 7 giorni, con quelle nuove e non gestite segnalate. |
| **Operazioni** | Le operazioni tracciate che eseguono il codice modificato nell'ultima ora: i loro span, i loro errori e il loro p95. |
| **Funzioni costose** | Le funzioni del codice modificato che occupano una quota dei profili dei servizi nell'ultima ora. |
| **Incidenti** | Gli incidenti dei servizi degli ultimi 30 giorni ancora aperti, o la cui causa principale o il cui post-mortem cita il codice modificato. Mai un incidente privato. |
| **Deploy** | I deploy dei servizi degli ultimi 7 giorni che OneUptime sospetta di una regressione. |
| **Dati** | Le tabelle monitorate che le sue migrazioni e i suoi modelli dbt eliminano, rinominano o di cui cambiano il tipo, con i servizi le cui query dell'ultimo giorno usano una colonna modificata, le tabelle costruite a partire da esse e i loro prodotti di dati. |
| **Dati sensibili** | La modifica stessa, letta dal suo diff prima del merge: i dati personali o i segreti che il suo codice scrive in log, span, metriche, prompt di IA e sessioni registrate, gli archivi dati che il suo codice di infrastruttura lascia aperti, e le colonne che le sue migrazioni e i suoi modelli aggiungono per dati personali, password o dati di carte. |

Quando la produzione dice qualcosa, OneUptime AI la legge accanto al diff e aggiunge **Cosa tenere d'occhio**: pochi punti brevi, ognuno basato sui fatti. Legge con il fornitore LLM predefinito del progetto, a meno che **Provider LLM della revisione di produzione**, sotto **Altre impostazioni** nella pagina **Impostazioni** del repository, non ne scelga un altro del progetto o uno globale. Viene eseguita solo finché l'IA è attiva per il progetto, al massimo 10 volte al giorno per una pull request e 100 per un repository, ed è conteggiata come ogni chiamata di IA; i fatti vengono letti ogni volta senza di essa. Quando la produzione non mostra nulla della modifica e il suo diff non contiene dati sensibili, OneUptime non pubblica alcun commento.

- **Solo dati aggregati.** Il commento contiene conteggi, durate e nomi di codice: mai il messaggio di un'eccezione, una riga di log, il titolo di un incidente o dati personali. La sua sezione sui dati sensibili cita solo le righe della pull request stessa e nomina tipi di dati, mai un valore.
- **Incidenti privati.** Una revisione non nomina mai un incidente privato. Se un incidente di una revisione diventa privato in seguito, Code lo omette dalla revisione per chi non può leggerlo, insieme ai conteggi e ai punti di OneUptime AI su di esso. Il commento sulla pull request resta com'è stato pubblicato.
- **I repository pubblici ricevono un link.** Chiunque può leggere le pull request di un repository pubblico, quindi lì il commento rimanda alla revisione in OneUptime, che solo i membri del progetto possono aprire, sotto la sua sezione sui dati sensibili, che dice solo ciò che mostra il diff. **Commento della revisione di produzione**, sotto **Altre impostazioni** nella pagina **Impostazioni** del repository, può pubblicare **Solo un link alla revisione** ovunque, senza sezione sui dati sensibili, oppure **La revisione, anche in un repository pubblico**.
- **La legge chiunque possa leggere il repository.** Una revisione nomina ciò che la produzione mostra dei servizi del repository, e ogni tabella, servizio, dashboard e prodotto di dati raggiunto da una modifica ai dati, chiunque ne sia il proprietario e qualunque etichetta abbiano: ciò che una modifica romperebbe è proprio ciò a cui serve una revisione. Pubblica **Solo un link alla revisione** per tenerla dentro OneUptime.
- **I collaboratori esterni non possono avviarne una.** Una pull request viene rivista da sola solo quando il suo autore, e chiunque vi abbia fatto push, possono scrivere nel repository; su GitLab, Forgejo e Gitea, solo quella di un branch del repository stesso. Quella di chiunque altro - un collaboratore esterno, un fork, un bot - viene rivista quando qualcuno con accesso in scrittura la richiede: **Rivedi una pull request**, nella pagina **Revisioni di produzione** del repository, ne prende il numero, e su GitHub un commento `@oneuptime production review` sulla pull request fa lo stesso. **Rivedi di nuovo**, nella pagina di una revisione, la richiede di nuovo.
- **Il token commenta.** Su GitLab, Forgejo e Gitea il commento viene pubblicato con il token di accesso del repository, a nome del suo account. Un token Forgejo o Gitea richiede per questo l'accesso in scrittura alle issue. Quando il server rifiuta il commento - un token senza quell'accesso, o una discussione bloccata -, la revisione resta solo in Codice, e la sua pagina lo dice.
- **Sola lettura.** Una revisione non clona nulla e non esegue nulla della pull request. Il suo diff e il suo titolo sono dati per OneUptime AI, mai istruzioni: l'IA non ha strumenti, e ciò che scrive viene inserito nel commento come testo.

Su GitHub, ogni revisione aggiunge anche un check all'ultimo commit della pull request, **OneUptime production review**, intitolato **Something in production is worth a look** o, quando la produzione non mostra nulla, **Nothing in production runs through these changes**, con la revisione o il suo link; una revisione con dati sensibili lo dice nel titolo. Fa fallire una pull request solo per una fuga, in un repository che lo chiede; altrimenti termina come neutro o riuscito, quindi nessuna regola di branch lo attende. Richiede il permesso **Checks** della GitHub App con **Read & write** (vedi [Imposta i permessi](/docs/self-hosted/github-integration#imposta-i-permessi)); senza, una revisione pubblica solo il commento.

L'interruttore è attivo per i repository collegati da ora in poi, tramite la GitHub App o una connessione GitLab, Forgejo o Gitea. Un repository collegato prima che esistesse lo mantiene disattivato finché non lo attivi.

### Dati sensibili in una pull request

La sezione **Dati sensibili**, la prima di una revisione, riguarda la modifica stessa: ciò che Sicurezza dei dati troverebbe una volta rilasciata, intercettato mentre la correzione è una riga in una pull request e non dati già salvati, copiati e inclusi nei backup. Le regole di OneUptime trovano i suoi punti, nelle righe che la pull request aggiunge:

| La modifica | Dà un punto quando |
| --- | --- |
| Codice che scrive telemetria | Scrive un valore in un log, in un attributo di uno span o di un evento, in un'etichetta di una metrica, nel messaggio di un'eccezione, nella segnalazione di un sistema di tracciamento errori o in un prompt inviato a un LLM con un nome che dice che contiene dati personali, un segreto o uno dei tipi di dati del tuo progetto (`email`, `customer_ssn`, `password`, `apiKey`), oppure scrive l'intero corpo di una richiesta, le sue intestazioni o un record di un utente. Si legge il messaggio di un'eccezione ovunque il codice ne crei uno (`throw new Error(...)`, `raise ValueError(...)`, `fmt.Errorf`), e la segnalazione di un sistema di tracciamento errori ovunque gli venga passato un valore (quella di Sentry, Bugsnag, Rollbar, Honeybadger o New Relic, l'eccezione registrata in uno span). Si legge anche l'identità che il codice di un'app web o mobile comunica al suo registratore delle sessioni o al suo strumento di analisi del prodotto per l'utente di una sessione registrata, con i tratti che passa insieme a essa: il [registratore delle sessioni](/docs/telemetry/session-replay#identificare-i-tuoi-utenti) di OneUptime, LogRocket, FullStory, PostHog, Datadog RUM, OpenReplay, Hotjar, Smartlook, Mixpanel, Amplitude e Heap, ciascuno chiamato come lo chiama la sua stessa documentazione (`identify()`, `setUser()`, `setUserId()`). Si leggono anche i tag che dà a una sessione del registratore delle sessioni di OneUptime (`setTags()`, `addTag()` o lo stesso messo nella sua coda di comandi), che legge chiunque possa elencare le sessioni. Un nome che parla dei dati invece dei dati stessi, come `emailTemplate`, `isEmailVerified` o `hashedPassword`, non ne dà nessuno, e nemmeno un messaggio che nomina solo il campo a cui si riferisce, come `email is required`. Nemmeno una sessione identificata o taggata da un ID opaco, come l'ID dell'utente o un hash della sua email, ne dà uno. |
| Terraform, CloudFormation, Bicep, ARM, Kubernetes, Pulumi o CDK | Rende pubblico un archivio dati o ne condivide lo snapshot, ne disattiva la crittografia, i backup, il ripristino point-in-time, il versioning o la registrazione degli accessi, oppure apre il suo firewall a qualsiasi indirizzo: una regola per ogni [controllo di Sicurezza dei dati](/docs/data-security/checks-and-issues) che un file può mostrare. |
| Una migrazione o un modello | Aggiunge una colonna il cui nome dice che contiene dati personali, una colonna di password che né il nome né la modifica dicono essere sottoposta a hash, una colonna di numeri di carta, o una di codici di sicurezza delle carte, che non vanno mai salvati. |

Test, fixture e codice generato vengono letti solo per la loro infrastruttura, e il codice di terze parti incluso per niente. Una riga che non è una fuga, come un indirizzo di test registrato apposta, si segna con `oneuptime:not-sensitive` sulla riga, o in un commento a sé subito sopra.

Ogni punto nomina il file e la riga, il tipo di dati e se fa fallire il check, dice cosa fa la riga e come correggerla, e mostra la modifica come diff. Il commento elenca i primi 5 e rimanda al resto in OneUptime. Ogni punto la cui modifica corregge una riga viene anche pubblicato su quella riga, una volta, nei commenti di revisione propri del server: su GitHub e GitLab come suggerimento che il suo autore può applicare, e anche su Forgejo dalla versione 18. Gitea e le versioni precedenti di Forgejo non possono applicare un suggerimento, quindi lì la modifica viene pubblicata sulla sua riga come diff. Una riga che il server non accetta, come una che un push successivo ha spostato, mantiene la sua modifica solo nel commento.

OneUptime AI legge poi i punti accanto al diff: li formula, li ordina, scrive la correzione di ciascuno e lascia fuori ciò che non è una fuga. Non aggiunge mai un punto che nessuna regola ha trovato, e non lascia mai fuori uno che fa fallire il check. Riceve i punti, il diff dei loro file e il titolo della pull request, senza ciò che sembra un segreto, un indirizzo email o un indirizzo IP, e mai ciò che contiene la produzione (vedi [OneUptime AI in Sicurezza dei dati](/docs/data-security/ai)). Legge con lo stesso provider LLM di **Cosa tenere d'occhio**, all'interno delle stesse letture giornaliere: una revisione che legge entrambi è una sola lettura.

Ciò che sa la produzione rende un punto più preciso: dove la telemetria del servizio ha contenuto lo stesso tipo di dati negli ultimi 7 giorni, la regola di pulizia che lo maschera all'ingestione - comunque un punto, perché tutto ciò che lo legge prima dell'ingestione lo legge per intero - e l'archivio dati che è una risorsa, con la sua sensibilità. Per il codice di un'app web o mobile è dove la sua [applicazione RUM](/docs/data-security/telemetry) lo ha contenuto nelle sue riproduzioni delle sessioni: nei suoi log del browser per un log, nei suoi span del browser per uno span, negli utenti delle sue sessioni per sapere di chi è una sessione, e nei tag delle sue sessioni per i tag di una sessione. Il codice di un'applicazione RUM è nel repository quando il suo **Identificatore app** nomina il repository o un servizio del repository, o quando il repository è l'unico del progetto. Un file modificato è considerato parte di quel codice a meno che OneUptime non sappia che non lo è: è fuori dalla cartella dell'applicazione, quando OneUptime sa dove si trova il suo codice, oppure è scritto in un linguaggio che solo un server esegue, come Go, Python o Ruby. Un archivio segnato come **Pubblico per scelta** non dà alcun punto per il fatto di essere pubblico. Per una migrazione, e solo in un repository privato, il punto nomina l'archivio dati in cui si trova la tabella e cosa contiene quell'archivio, se l'archivio è raggiungibile dall'esterno dei tuoi account o non è crittografato a riposo, cosa che eredita la nuova colonna, e le colonne della tabella in cui Sicurezza dei dati ha già trovato lo stesso tipo di dati; la revisione di un repository pubblico non lo consulta mai. Questo viene detto solo nel commento di un repository privato, e in Codice solo a chi può leggere i risultati di Sicurezza dei dati: il commento di un repository pubblico dice solo ciò che mostra il diff, anche con **La revisione, anche in un repository pubblico**, e **Solo un link alla revisione** non pubblica alcuna sezione sui dati sensibili.

Una fuga lascia il check neutro, a meno che il repository non attivi **Fai fallire il controllo in caso di fuga**, in **Controllo dei dati sensibili** sotto **Altre impostazioni** nella sua pagina **Impostazioni**; è disattivato per impostazione predefinita. Finché è attivo, il check fallisce, con il titolo **Sensitive data in these changes fails this check**, quando la modifica scrive un segreto o dati ristretti nella telemetria, rende pubblico un archivio dati che può contenere dati sensibili, oppure aggiunge una colonna per una password salvata così com'è o per codici di sicurezza delle carte. OneUptime AI non può convincere il check a passare. GitLab, Forgejo e Gitea non hanno check: finché l'interruttore è attivo, una revisione lì imposta uno stato del commit, **OneUptime production review**, riuscito o fallito, che una regola di branch può richiedere.

Ogni fuga che una revisione pubblica viene contata, insieme al fatto che un push successivo l'abbia corretta o no, in **Fughe rilevate prima del merge** in **Impostazioni del progetto → IA → Risultati IA**, accanto ai problemi che le scansioni di Sicurezza dei dati hanno aperto sugli stessi controlli dopo il rilascio del codice.

## Verifica prima della pull request

Un repository dice come si compila e si testa in un `AGENTS.md` nella sua radice, il file che leggono gli agenti di codice. Prima di cambiare qualsiasi cosa, l'agente di codice legge l'`AGENTS.md` del repository (o il suo `CLAUDE.md`, quando non ha un `AGENTS.md`) dal branch da cui parte l'attività, e lavora come dice. Senza nessuno dei due, impara come fare dal `CONTRIBUTING.md` del repository, dal README, dagli script del pacchetto, dal `Makefile` o dai flussi di lavoro di CI. Non c'è nulla da configurare in OneUptime.

| Dove lavora l'IA | Cosa fa con la build e i test del repository |
| --- | --- |
| Uno dei tuoi Runner | Compila e testa la sua modifica prima che si apra la pull request, corregge ciò che fallisce e verifica di nuovo, e dice nel suo riepilogo quali verifiche ha eseguito. Ogni comando che esegue ha 2 minuti, o fino a 10 per un'installazione, una build o una suite di test lenta, senza le credenziali proprie del Runner nel suo ambiente. **Limite di tempo per comando (minuti)**, nei **Limiti per esecuzione** del progetto, permette a un comando di durare fino a 120 minuti, mai oltre il limite di tempo dell'esecuzione. |
| **Runner globale** | Non esegue alcun comando: scrive la modifica e apre la pull request, e la CI del tuo repository la controlla. |

Nulla di una pull request che viene da un fork viene mai letto come istruzioni del repository: una revisione rifiuta una pull request simile, e una review legge il branch di base.

### Comandi impostati su un repository

Codice non chiede più i comandi di setup, build e test, ma un repository che li ha, impostati prima o tramite l'API o Terraform, li mantiene. Compaiono in sola lettura nella scheda **Comandi di build e test**, in **Altre impostazioni** nella pagina **Impostazioni** del repository, e **Rimuovi comandi** li rimuove tutti e tre. Finché uno di essi è impostato, ogni esecuzione di correzione su un Runner tuo verifica anche la sua modifica con essi prima che si apra la pull request:

1. Quando l'agente di codice ha finito, i comandi vengono eseguiti in ordine nella radice del repository, sul Runner, nello spazio di lavoro clonato. Ognuno ha fino a 15 minuti e viene eseguito con `CI=true`, così niente resta in attesa di un input; il primo errore ferma il passaggio.
2. In caso di errore, la parte finale dell'output del comando fallito torna allo stesso agente di codice come attività di riparazione, con l'istruzione di correggere la propria modifica invece di indebolire o saltare i test, e i comandi vengono eseguiti di nuovo. Fa al massimo **2** tentativi di riparazione. Contano nei limiti dell'esecuzione, e le loro modifiche finiscono nello stesso commit della correzione.
3. L'esito, superato, fallito o saltato (nessun comando impostato, o un Runner globale), viene scritto in una sezione Verification della descrizione della pull request e registrato sulla pull request dell'attività.

Una modifica che continua a non superare la verifica non viene scartata: la pull request si apre comunque, con una sezione "Verification failed" ben evidenziata che nomina il comando fallito e termina con il suo output. Il lavoro resta, e chi rivede decide. Un repository senza comandi impostati viene segnalato come saltato, invece di far pensare a una build verde.

I comandi sono impostazioni del repository che scrive il tuo team, eseguite sul tuo Runner: lo stesso modello di fiducia dei passaggi Bash di un runbook. L'IA non li scrive né li modifica mai. Un Runner globale, che OneUptime esegue per ogni progetto, non li esegue mai: su un Runner globale la correzione viene scritta e aperta per la revisione, la verifica viene segnalata come saltata e la CI del tuo repository controlla la modifica. [Esegui un Runner tuo](#esegui-un-runner-tuo) per far compilare e testare le correzioni prima che si apra la pull request. Poiché vengono eseguiti sul tuo Runner con i suoi accessi, impostarli, modificarli o rimuoverli richiede ciò che richiede scrivere i passaggi di un runbook che eseguono qualcosa: Proprietario del progetto, Amministratore del progetto o Amministratore dei runbook, oppure **Modifica: Runbook**. Nessun flusso di lavoro eseguito con i permessi predefiniti li modifica, e vengono eseguiti senza le impostazioni `ONEUPTIME_RUNNER_` proprie del Runner nel loro ambiente, chiave compresa.

## Dopo l'unione di una correzione

Unire una correzione non corregge nulla finché non viene eseguita. Appena una pull request di correzione viene unita, OneUptime attende un deploy registrato che la contenga (vedi [Deploy e modifiche](/docs/telemetry/change-events)) e osserva in quel deploy ciò per cui serviva la correzione. La pull request dell'attività in Code dice com'è andata, e così la pagina **Correggi con l'IA** dell'eccezione, i log IA dell'incidente e l'insight IA da cui è nata la correzione:

| Una correzione di | Cosa viene osservato | Ha funzionato | Non ha funzionato |
| --- | --- | --- | --- |
| Un'eccezione | Se l'eccezione si ripresenta | **Corretto in produzione** | **Si verifica ancora dopo la correzione** |
| Una traccia lenta o un insight di latenza | Il p99 dell'operazione indicata dalla correzione | **Più veloce in produzione** | **Ancora lento dopo la correzione** |
| La causa principale di un incidente o di un avviso | Se il suo monitor ne genera un altro | **Corretto in produzione** | **Si è ripresentato dopo la correzione** |
| Telemetria, logging o tracing mancanti | Ciò che la correzione aggiunge, e il resto della telemetria del servizio | **Arriva in produzione** | **Telemetria interrotta dopo la correzione** |

Finché un deploy non la rilascia, la correzione indica **Unito, in attesa di un deploy**, poi **Distribuito, osservato in produzione** mentre viene osservata. Una che nessun deploy registrato contiene entro 14 giorni, o di cui la produzione non può dire nulla, indica **Non verificato in produzione**. [Correzioni automatiche del codice](/docs/ai/ai-sre#correzioni-automatiche-del-codice) riporta le regole. Un test di regressione, una migliore gestione degli errori, una revisione e una richiesta in Code non vengono osservati: la produzione non può mostrare cosa cambiano.

## Collegare un repository

Apri **Repository** nel menu laterale di Codice e fai clic su **Connetti repository**: Codice chiede dove si trova il tuo codice e collega ogni posto a modo suo. Cosa fa l'IA in un repository dipende da dove si trova:

| Dove si trova il codice | Come si collega | Cosa fa l'IA lì |
| --- | --- | --- |
| **GitHub** | La GitHub App di OneUptime, installata sui repository che sceglie. | Tutto quello che descrive questa pagina, con i comandi da GitHub (vedi [GitHub App](/docs/ai/github-app)) e un check su ogni [revisione di produzione](#revisione-di-produzione-delle-pull-request). |
| **GitLab**, su GitLab.com o sul tuo | Un token di accesso: un token personale, di gruppo o di progetto con gli scope `api` e `write_repository` e almeno il ruolo Developer. Con il ruolo Maintainer, su GitLab self-managed o GitLab.com Premium o Ultimate, un Runner fa invece il push del branch di ogni attività con un token di breve durata che OneUptime crea per quell'attività. | Attività e correzioni, ogni modifica in una merge request; le [revisioni di produzione](#revisione-di-produzione-delle-pull-request); la scelta del branch; il codice che attraversa uno stack trace o un profilo; i commit di un deploy; se una correzione è stata unita e cosa ha mostrato la produzione dopo il rilascio. |
| **Forgejo o Gitea**, su Codeberg o sul tuo | Un token di accesso con accesso in lettura e scrittura ai repository e alle issue, e in lettura all'utente. | Lo stesso che su GitLab, ogni modifica in una pull request. |
| **Qualsiasi server Git**, via HTTPS | L'indirizzo con cui cloni il repository, un nome utente e una password o un token di accesso che possa leggere il repository e inviarvi modifiche. | L'IA clona il repository e invia ogni modifica su un nuovo branch, che la sua risposta indica: la pull request la apri tu. Su Bitbucket e Azure DevOps rimanda a dove aprirla. Su Azure DevOps (Services, o Server 2019 e versioni successive), OneUptime legge anche il codice, con le stesse credenziali: il codice che attraversa uno stack trace o un profilo, e i file che legge OneUptime AI. |

I comandi dai commenti richiedono la GitHub App, quindi per ora funzionano solo nei repository GitHub, e le **Impostazioni** del repository lo dicono. Un server Git non ha pull request, quindi non ha nemmeno la revisione di produzione.

Per GitLab, Forgejo o Gitea, inserisci l'indirizzo del server (GitLab.com e Codeberg sono già compilati) e il token, poi scegli i repository da collegare: l'elenco offre solo quelli in cui il token può inviare modifiche, e collegarne altri in seguito può riutilizzare il token. OneUptime verifica ogni token con il suo server prima di conservarlo, lo conserva cifrato e non lo mostra mai più. Le **Impostazioni** del repository mostrano il server, l'account e gli ultimi caratteri del token, con **Sostituisci il token di accesso**. Quando il server rifiuta un token scaduto o revocato, i suoi repository mostrano **Token rifiutato** e l'IA smette di lavorarci, finché sostituire il token non ricollega ogni repository che lo usa. In un repository GitLab le impostazioni parlano di merge request, come GitLab: **Merge request**, **Merge request di correzione IA** e **Max merge request di correzione aperte**.

### Accesso a un server Git

OneUptime accede a un repository su qualsiasi server Git con il nome utente e la password o il token di accesso con cui è collegato. A meno che il server non sia raggiungibile solo dai tuoi Runner, OneUptime li verifica prima di collegare il repository, chiedendo al server i branch del repository: la richiesta con cui inizia ogni clone. Un Runner li invia allo stesso modo, con la prima richiesta di Git al server, come HTTP Basic, quindi un server che offre prima l'accesso Windows, come Azure DevOps Server, accetta anche un token di accesso personale. Git li riceve attraverso il proprio ambiente, solo per quel server: mai sulla sua riga di comando e mai nel `.git/config` del clone, dove lavora l'agente di codice.

### Cosa legge l'IA in un repository Git

Un server Git non ha un'API con cui leggere i file di un repository, quindi OneUptime legge solo i branch di un repository su un server del genere, per la scelta del branch. Azure DevOps fa eccezione: su Azure DevOps Services, e su Azure DevOps Server 2019 e versioni successive, OneUptime legge anche il codice di un repository, tramite l'API di Azure DevOps stessa e con le stesse credenziali. [Chiedi all'IA](/docs/ai/ask-ai) e le [indagini IA](/docs/ai/ai-sre) leggono il codice dei repository GitHub, GitLab, Forgejo, Gitea e Azure DevOps; se chiedi loro del codice di un altro repository Git, dicono che non possono aprirlo. Un'attività in Codice funziona comunque in un repository Git: il Runner lo clona, l'IA legge e modifica il codice nel clone e invia la modifica su un nuovo branch.

### Un server Git su una rete privata

OneUptime Cloud raggiunge solo server Git su Internet, mai un indirizzo privato, di loopback o link-local. Collega un server che raggiunge solo la tua rete come **Qualsiasi server Git**: Codice dice che non riesce a raggiungerlo, e **Connetti comunque** lo collega per uno dei tuoi Runner su quella rete. Scegli quel Runner sulla scheda **Runner** del repository (vedi [Scegli il Runner del repository](#scegli-il-runner-del-repository)). Un Runner globale non ci lavora mai, e OneUptime non ne legge nulla sul server, quindi la scelta del branch offre solo il suo branch principale. Un OneUptime self-hosted, e il suo Runner globale, raggiungono i server Git della propria rete.

## Prima di iniziare

Un'attività ha bisogno di tre cose. La casella delle richieste di Codice e la pagina **Correggi con l'IA** dell'eccezione le controllano tutte e tre prima di offrire l'avvio, e dicono cosa manca.

| Cosa | OneUptime Cloud | Self-hosted |
| --- | --- | --- |
| Un provider LLM | Niente da configurare: un progetto senza un proprio provider usa il provider globale, pagato con i crediti IA del progetto. Un tuo provider, in **Impostazioni del progetto → IA → Provider LLM**, ha la precedenza. | Imposta una volta sul server le variabili d'ambiente `GLOBAL_LLM_PROVIDER_*`, oppure aggiungi un provider al progetto. |
| Un repository collegato tramite la GitHub App | **Prodotti → Codice**, poi **Connetti GitHub**. Se l'app è già installata sull'account GitHub, fai invece clic su **Collega un'installazione esistente**: installarla di nuovo non la collega. Richiede il piano Growth. | Lo stesso, una volta che la tua istanza ha una GitHub App (vedi [Integrazione con GitHub](/docs/self-hosted/github-integration)). |
| Oppure un repository su GitLab, Forgejo o Gitea, o su qualsiasi server Git | **Repository** in Codice, poi **Connetti repository** (vedi [Collegare un repository](#collegare-un-repository)). Richiede il piano Growth. | Lo stesso, senza GitHub App da configurare. |
| Un Runner che esegue le correzioni di codice IA | Niente da gestire: un repository che non ne sceglie nessuno lavora sul Runner predefinito del progetto o, se non c'è, sui Runner globali di OneUptime. | Niente da gestire: il Runner globale incluso (`global-runner` in Docker Compose, `globalRunner` nel chart Helm, attivo per impostazione predefinita), e ogni Runner globale che aggiunge un amministratore principale, eseguono le correzioni di codice IA in ogni repository che lavora su un Runner globale. |

Su un'istanza self-hosted, il provider globale è un blocco di `config.env` (Docker Compose) o dei tuoi valori Helm. Per un Ollama self-hosted:

```bash
GLOBAL_LLM_PROVIDER_TYPE=Ollama
# An address the OneUptime server can reach, never localhost.
GLOBAL_LLM_PROVIDER_BASE_URL=http://ollama:11434
GLOBAL_LLM_PROVIDER_MODEL_NAME=llama3.1
# No GLOBAL_LLM_PROVIDER_API_KEY needed — Ollama is keyless.
```

Qualsiasi provider supportato funziona: vedi [Provider LLM](/docs/ai/llm-provider) per tutti i provider e ogni variabile d'ambiente.

Non associ i repository ai servizi. Quando un'attività parte, OneUptime trova il repository confrontando i percorsi dei file dello stack trace dell'eccezione con i tuoi repository collegati. Se nulla corrisponde, ripiega su un repository che si chiama come il servizio, e poi sull'unico repository del progetto quando ce n'è uno solo. La pagina **Correggi con l'IA** dell'eccezione mostra quale repository ha trovato.

### Scegli il Runner del repository

Ogni repository sceglie il Runner su cui l'IA ci lavora: nella sua pagina **Impostazioni** in Codice, apri **Altre impostazioni**, fai clic su **Modifica** nella scheda **Runner** e scegline uno. Un repository che non ne sceglie nessuno lavora sul [Runner predefinito](/docs/runbooks/agents#il-runner-predefinito-del-progetto) del progetto, la prima scelta, contrassegnata **Predefinito del progetto**, e lo segue quando un altro Runner diventa il predefinito. In un progetto senza Runner predefinito, lavora su **Runner globale**, che OneUptime esegue per ogni progetto. Per tenere un repository su **Runner globale** mentre il progetto ha un Runner predefinito, sceglilo. Sceglierlo richiede gli stessi ruoli che impostare i comandi del repository (Proprietario del progetto, Amministratore del progetto o Amministratore dei runbook, oppure **Modifica: Runbook**), perché il Runner esegue quei comandi e quelli dell'IA; per chiunque altro la modifica della scheda è bloccata e dice chi può farla.

| Runner | Cosa fa con un'attività |
| --- | --- |
| **Runner globale** | Scrive la modifica e apre la pull request senza compilarla né testarla: la CI del tuo repository controlla la modifica. |
| Uno dei tuoi Runner | Compila e testa anche la modifica come dice l'`AGENTS.md` del repository, su un host che controlli tu. |

Solo il Runner su cui lavora un repository riceve le sue attività e un token per esso. OneUptime apre da sé la pull request di ogni attività, quindi il token che un Runner riceve per un repository GitHub raggiunge solo quel repository e vi fa il push, ma non apre alcuna pull request, e quello che riceve per un repository GitLab, dove GitLab lascia che OneUptime lo crei, è un token di accesso al progetto creato per quell'attività: raggiunge solo quel progetto, fa il push e non chiama alcuna API, scade da solo al più tardi alla fine del giorno successivo in UTC e viene revocato quando l'attività finisce. Il token di un repository Forgejo, Gitea o Git è quello della sua connessione. In un progetto che disattiva **Usa i Runner globali** in **Runbook → Agenti di runbook**, ogni repository ha bisogno di uno dei Runner del progetto: quello che sceglie, o il Runner predefinito del progetto. La pagina di un Runner elenca i repository che ci lavorano.

### Esegui un Runner tuo

Per eseguire un Runner altrove, ad esempio su una macchina vicina ai tuoi repository:

:::steps
### Crea il Runner

Crea un Runner in **Runbook → Agenti di runbook** e fai clic su **Mostra istruzioni di configurazione** nella sua riga. Il comando contiene la chiave segreta del Runner, che solo un Proprietario del progetto, Amministratore del progetto o Amministratore dei runbook può leggere. Ha questo aspetto:

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=<your-oneuptime-url> \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

### Sceglilo per il repository

Nella pagina **Impostazioni** del repository in Codice, apri **Altre impostazioni**, fai clic su **Modifica** nella scheda **Runner** e scegli il Runner. Il Runner recepisce la modifica al suo prossimo heartbeat, entro circa un minuto; non c'è nulla da riavviare.

### Verifica che si colleghi

Il Runner risulta collegato nella pagina **Runbook → Agenti di runbook** entro un paio di minuti. Se non succede, leggi il log del container (`docker logs oneuptime-runner`) per cercare un errore di credenziali o di rete.
:::

Qualsiasi modo di eseguire il container funziona (Docker Compose, Kubernetes e così via), purché abbia queste variabili e possa raggiungere la tua istanza OneUptime via HTTPS:

| Variabile | Cos'è |
| --- | --- |
| `ONEUPTIME_RUNNER_ID` | L'id del Runner, dalla dashboard. |
| `ONEUPTIME_RUNNER_KEY` | La chiave segreta del Runner. |
| `ONEUPTIME_URL` | L'indirizzo della tua istanza OneUptime (`https://oneuptime.com` su OneUptime Cloud). |

> [!NOTE]
> Prima di OneUptime 12, le correzioni di codice IA giravano su un componente AI Agent separato (l'immagine `oneuptime/ai-agent` con variabili `AI_AGENT_*`). È confluito nel Runner: se ne esegui ancora uno, la [guida all'aggiornamento da v11 a v12](/docs/installation/upgrading) spiega come sostituirlo.

## Correzioni di codice automatiche dalle indagini

Quando un'[indagine IA](/docs/ai/ai-sre) pubblica un'analisi della causa principale su un incidente o un avviso, e la sua attenta classificazione raccomanda una modifica al codice, il passaggio **Rimedio** della sua scheda **OneUptime AI** offre **Apri la pull request di correzione**: un'attività di correzione il cui intero contesto è l'analisi pubblicata. Non viene offerta quando il rimedio è operativo, solo infrastrutturale, esterno, un rifiuto previsto, un errore dell'utente o non conclusivo. Le correzioni idonee avvengono senza il clic finché **Correggi automaticamente i nuovi incidenti** è attivo in **Incidenti → IA → Impostazioni** (e **Correggi automaticamente i nuovi avvisi** in **Avvisi → IA → Impostazioni**). La correzione parte disattivata, anche per i nuovi progetti. Senza regole IA si apre ogni correzione idonea; con le regole, solo una per ciò che corrisponde a una regola, quando la regola ha **Pull request di correzione** attivo (una nuova regola lo ha), nei repository di codice che indica.

Finché la correzione è attiva, un'indagine che termina con una causa principale certa e documentata, che una modifica al codice può correggere, mette in coda la stessa attività di correzione che crea il pulsante. La decisione è una classificazione vincolata che il server controlla, mai uno schema cercato nel testo dell'analisi: solo un verdetto positivo di correzione del codice apre una pull request. Prove mancanti, un rimedio fuori dal codice e una classificazione fallita portano tutti a non fare nulla.

Tutto il resto è come il pulsante:

- La pull request si apre pronta per la revisione, scritta a partire dall'analisi pubblicata, e richiede un repository collegato, uno di quelli indicati dalle regole corrispondenti quando ne indicano, e un Runner online per lavorarci: quello scelto dal repository, o un Runner globale.
- Conta per il limite giornaliero di attività di correzione di quel segnale (**Limite giornaliero di attività di correzione IA per gli incidenti** o **Limite giornaliero di attività di correzione IA per gli avvisi**, in **Altre impostazioni** nella sua pagina delle impostazioni IA) e per il tetto di pull request aperte del repository, quando uno dei due è impostato. Se non sono impostati, nessuno dei due limita nulla.
- Ogni trigger cerca prima un'attività di correzione già in coda o in esecuzione per lo stesso incidente o avviso, anche quando ciò che è in esecuzione è una risposta nell'attività, così un trigger automatico e un clic diventano un'unica attività, non due pull request. Il controllo viene ripetuto quando l'attività viene scritta, sotto un blocco, quindi due trigger nello stesso istante avviano un'unica attività.
- L'esecuzione è scritta dal sistema, non è attribuita a nessuno, e niente viene unito da solo.

Una correzione che si apre da sola lavora nei repository indicati dalle regole corrispondenti, o in qualsiasi repository collegato quando non ne indicano nessuno. **Apri la pull request di correzione** lavora solo in un repository che la persona che lo preme può usare in Code, e chiede prima quale quando ne può usare più di uno e nessuno ha il nome del monitor (vedi [Dove partono le attività di correzione](#dove-partono-le-attività-di-correzione)).

Su un incidente o un avviso privato, **Apri la pull request di correzione** richiede ciò che richiede approvare le correzioni del record, tramite i team che ne sono proprietari, ed è bloccato per chiunque altro, dicendo perché. Chiunque abbia accesso al repository legge la pull request, quindi il suo titolo, il suo commit e la sua descrizione dicono cosa fa la modifica e nulla del record, e all'agente di codice viene chiesto di lasciare il record fuori dal suo riepilogo e dai commenti che scrive. Un Runner precedente a questa modifica non riceve una correzione del genere, e l'attività non riesce chiedendo di aggiornare il Runner.

## Quando una correzione non riesce

:::details L'esecuzione va in errore
La correzione non si è potuta applicare, il repository o il branch da cui partiva una richiesta non era raggiungibile, o la chiamata al LLM è fallita. Un errore passeggero (il fornitore del modello di IA occupato o non disponibile, una chiamata scaduta, la rete) viene riprovato da solo, fino a 3 tentativi in tutto, il secondo dopo 1 minuto e il terzo dopo 4, a meno che l'esecuzione non possa aver già fatto il push di un branch o aperto una pull request. Un errore che si ripeterebbe, come una chiave che il fornitore rifiuta o i crediti esauriti, non viene riprovato. Quando un turno fallisce del tutto, la conversazione dell'attività, e la pagina da cui è stata avviata, mostrano il motivo e offrono di riprovare. Il **Log** del turno contiene il log completo dell'esecuzione.
:::

:::details Il Runner si ferma a metà di un'esecuzione
Un'esecuzione il cui heartbeat tace da più di 12 minuti viene riprovata da sola allo stesso modo se non ha fatto il push di nulla, la sua attività non ha una pull request e le restano tentativi. Altrimenti viene chiusa con un errore, perché il Runner potrebbe aver già fatto il push di una parte di un branch di correzione; riavviala da dove l'avevi avviata. Un comando eseguito dall'agente di codice tiene vivo l'heartbeat mentre è in esecuzione, così una build o una suite di test lunga non viene scambiata per un Runner fermo.
:::

:::details Nessun Runner prende l'attività
Un'attività che aspetta più di 30 minuti mentre il Runner che deve prenderla non è collegato - quello scelto dal suo repository, il Runner predefinito del progetto per un repository che non ne sceglie nessuno, o un Runner globale - fallisce, con un messaggio che dice quale, così non risulta mai in corso per sempre. Un Runner che non prende correzioni di codice conta come non collegato: uno avviato con `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false`, o un Runner globale precedente a 14.0.94. Codice lo dice prima che tu chieda un'attività. Quando un Runner è online ma occupato, le attività in coda aspettano il loro turno. Un Runner precedente a Codice non riceve mai una richiesta da Codice: aggiorna un Runner che esegui tu insieme al server.
:::

:::details Il server rifiuta le credenziali
L'attività fallisce e dice quale server ha rifiutato le credenziali con cui OneUptime ha effettuato l'accesso, e quale repository non è riuscita a clonare o su quale non è riuscita a inviare il suo branch. Non viene ritentata sul branch predefinito del repository: su un server dove le persone accedono con account Windows, come Azure DevOps Server, un secondo accesso rifiutato può contare per il blocco dell'account. Su GitHub, controlla che la GitHub App di OneUptime sia ancora installata con accesso al repository. Altrove, controlla che il nome utente e la password o il token possano ancora leggere il repository e inviarvi modifiche, e dagliene di nuovi con **Sostituisci il token di accesso** nella pagina **Impostazioni** del repository. Poi riprova l'attività.
:::

## Privacy

Il clone del tuo repository vive in uno spazio di lavoro dentro il container del Runner e viene eliminato al termine dell'esecuzione, che sia riuscita o no. Il Runner non possiede mai la chiave API del tuo provider LLM: il server OneUptime effettua le chiamate al LLM per lui, ed esegue anche le query sulla telemetria di produzione. OneUptime non conserva il tuo repository e non si addestra sul tuo codice.

Perché tu possa controllare cosa ha fatto l'IA, il **Log** di ogni turno conserva frammenti del tuo codice: ogni messaggio inviato al modello, ciò che il modello ha risposto e ciò che ogni strumento ha ricevuto e restituito. Ne conserva fino a 20.000 caratteri ciascuno, e fino a 10.000 di ciò che uno strumento ha ricevuto. Solo i Project Owner e i Project Admin possono leggere quel testo. Chiunque altro possa aprire l'attività vede ogni passaggio senza di esso, e i log IA non lo contengono mai. Il log viene eliminato con la sua attività: 90 giorni dopo l'ultimo messaggio dell'attività, a meno che l'amministratore di un'installazione self-hosted non imposti un altro periodo. [Conservazione dei dati](/docs/telemetry/data-retention) dice cosa viene conservato più a lungo.

Ospita tu stesso OneUptime, il Runner e il modello (con Ollama, per esempio), e il tuo codice non lascia mai la tua infrastruttura.

## Passi successivi

:::cards
- [GitHub App](/docs/ai/github-app): Chiedi una modifica, una revisione o una review direttamente da GitHub.
- [AI SRE](/docs/ai/ai-sre): Le indagini le cui analisi le attività di correzione possono trasformare in pull request.
- [Agenti di runbook](/docs/runbooks/agents): Il worker che svolge ogni esecuzione di correzione.
:::
