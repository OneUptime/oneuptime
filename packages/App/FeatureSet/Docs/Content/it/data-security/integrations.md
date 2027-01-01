# Integrazioni di Sicurezza dei dati

Sicurezza dei dati non gestisce un sistema di chiamata né una coda di sicurezza propri. Passa ciò che trova alle parti di OneUptime che lo fanno già: un problema Critico diventa un caso di sicurezza, può chiamare chi è di reperibilità o dichiarare un incidente, e ogni nuovo problema viene inviato via email ai proprietari dell'archivio. I flussi di lavoro, OneUptime AI, l'API, Terraform e il server MCP raggiungono tutto ciò che conserva.

:::cards
- [Security Operations](#security-operations): Un caso di sicurezza per ogni archivio con un problema Critico.
- [È stata una violazione dei dati?](#è-stata-una-violazione-dei-dati): Ogni esposizione Critica valutata: per quanto tempo, chi poteva leggere i dati, di chi erano e le leggi sulle violazioni dei dati che possono applicarsi.
- [Avvisi e reperibilità](#avvisi-e-reperibilità): Chiama chi è di reperibilità quando un problema si apre come Critico o lo diventa.
- [Incidenti](#incidenti): Dichiara un incidente per una violazione di cui deve occuparsi il tuo processo di gestione degli incidenti.
- [Proprietari](#proprietari): A chi appartiene ogni archivio, impostato a mano o da regole, e l'email che ricevono i proprietari.
- [OneUptime AI](#oneuptime-ai): Analizza un problema, apri una pull request che lo corregge, o fai domande sui tuoi dati a Chiedi all'IA e lasciala agire, con la tua approvazione.
- [Chiudere un'esposizione](#chiudere-unesposizione): Blocca l'accesso pubblico o interrompi la condivisione, da un problema o da un playbook, e attiva una protezione mancante da un problema.
:::

## Come funziona

```mermaid title="Cosa segue un problema"
flowchart TB
    issue["Si apre un<br/>problema,<br/>o si riapre"] --> critical{"È Critico?"}
    worse["Un problema<br/>aperto diventa<br/>Critico"] --> critical
    critical -->|"Sì"| soc["Un caso di<br/>sicurezza<br/>sull'archivio"]
    critical -->|"Sì, se gli avvisi<br/>sono attivi"| alert["Un avviso<br/>che chiama<br/>chi è di<br/>reperibilità"]
    critical -->|"Sì, se gli incidenti<br/>sono attivi"| incident["Un incidente<br/>gestito<br/>dal tuo processo"]
    issue --> owners["Un'email ai<br/>proprietari<br/>dell'archivio"]
    issue --> flows["I flussi di lavoro che<br/>osservano<br/>i problemi"]
```

Ognuna di queste viene eseguita quando una valutazione apre un problema, o lo riapre, e nessuna attende che gli altri archivi del progetto siano controllati. Un problema aperto che diventa Critico, come quello di un bucket pubblico in cui una scansione trova poi numeri di carta, avvia in quel momento il suo caso, il suo avviso e il suo incidente. Ciò che un problema avvia viene scritto insieme al problema: se proprio in quel momento il database non risponde o il server si riavvia, OneUptime riprova per un quarto d'ora. Il caso, l'avviso, l'incidente e l'email arrivano una volta a ogni apertura del problema, e non una seconda volta perché nel frattempo qualcuno ne ha risolto o eliminato uno, o perché il problema è stato meno grave per un certo periodo. L'avviso di un problema che si chiude viene risolto allo stesso modo. Ciò che ha fatto ognuna, e ciò che non è stato possibile fare, viene scritto nella **Cronologia** del problema, e la pagina del problema rimanda al caso, all'avviso e all'incidente che ha avviato.

| Impostazione | Predefinito | Cosa fa |
| --- | --- | --- |
| **Apri casi di sicurezza** | Attivo | Un problema Critico apre un caso di sicurezza, raggruppato per archivio. |
| **Genera avvisi** | Disattivato | Un problema Critico genera un avviso, che chiama chi è di reperibilità. |
| **Gravità avviso** | Vuoto | La gravità di quegli avvisi. Se è vuota, è la più grave del progetto. |
| **Dichiara incidenti** | Disattivato | Un problema Critico dichiara un incidente, preso in carico dal tuo processo di gestione degli incidenti. |
| **Gravità incidente** | Vuoto | La gravità di quegli incidenti. Se è vuota, è la più grave del progetto. |
| **Notifica ai proprietari** | Attivo | Ogni nuovo problema viene inviato via email ai proprietari del suo archivio. |

## Security Operations

Ogni archivio è un'entità a sé in Security Operations, di tipo **Archivio dati**. Con **Apri casi di sicurezza** attivo, un problema Critico viene inviato a Security Operations come rilevamento sull'archivio:

- la sua origine è **Sicurezza dei dati**, e la sua regola prende il nome dal controllo, come `Data Security: public-read`;
- è Critico, quindi il caso che apre ha la priorità Critica del progetto;
- è raggruppato per archivio: un secondo problema Critico sullo stesso archivio si aggiunge al caso aperto che lo riguarda invece di aprirne un altro.

Da lì il caso si gestisce come qualsiasi altro: viene assegnato, annotato e chiuso, e i playbook del progetto vi rispondono. I rilevamenti dell'archivio contano per il suo rischio in [Rischio delle entità](/docs/telemetry/security-entity-risk), come quelli di qualsiasi entità. Vedi [Casi di sicurezza e playbook](/docs/telemetry/security-cases).

Ogni caso di sicurezza, qualunque cosa l'abbia aperto, mostra i dati a rischio nel suo **Impatto**: gli archivi con dati sensibili di cui tratta il caso, e ogni archivio che i suoi utenti e ruoli possono raggiungere, il più sensibile per primo, con cosa contiene ciascuno, circa quanti record, quanto è esposto e quante identità possono raggiungerlo. Una sessione di ruolo assunto che il caso nomina conta come il suo ruolo, e un indirizzo email come gli utenti cloud a cui appartiene. Viene letto con le autorizzazioni proprie di chi legge, così un ruolo che non può leggere Sicurezza dei dati vede che quella parte è esclusa.

Le modifiche ai tuoi archivi più sensibili arrivano a Security Operations come [eventi di sicurezza](/docs/telemetry/security-events). Quando il log attività di un account AWS collegato mostra una modifica di chi può accedere a un archivio con dati di livello **Ristretto** o **Confidenziale**, della sua protezione o dei suoi snapshot, la modifica diventa un evento: che cosa è stato fatto, su quale archivio, quanto è sensibile, quando e da chi, e se è stato OneUptime stesso. Quattro regole pronte, sotto **Sicurezza dei dati** nella **Libreria di regole**, trovano le modifiche su cui intervenire: un bucket reso pubblico, uno snapshot di database condiviso, un database esportato e la disattivazione della cifratura, del controllo delle versioni o della registrazione degli accessi di un bucket.

## È stata una violazione dei dati?

Per un'esposizione Critica di un archivio con dati di livello **Ristretto** o **Confidenziale** - aperto a chiunque su internet, condiviso con account esterni ai tuoi, o uno snapshot che altri possono ripristinare - il caso viene valutato da solo, non appena si apre. Ogni altro caso relativo a un archivio dati viene valutato quando una persona preme **Valuta questa esposizione** nella sua **Panoramica**. La valutazione viene ricavata da semplice codice a partire da ciò che OneUptime ha registrato, e viene ricavata di nuovo ogni volta che viene letta:

- **Per quanto tempo è rimasto aperto**: dalla modifica nel log del tuo cloud che ha esposto l'archivio, se ne è stata registrata una nei 30 giorni prima della scoperta dell'esposizione, altrimenti almeno da quando Sicurezza dei dati l'ha scoperta; fino a quando la risposta stessa di Sicurezza dei dati l'ha chiuso, una modifica l'ha chiuso o un controllo l'ha trovato chiuso.
- **Chi poteva leggerlo**: se l'archivio registrava le letture. Dove non lo faceva, la valutazione dice «Le letture non sono state registrate. Considera i dati come letti.» Conta gli account esterni alla tua azienda che potevano leggere l'archivio, e quanti di questi hanno usato il proprio accesso mentre era aperto, senza mai nominarli. Se l'archivio è un bucket S3 che registra i propri accessi al server, **Leggi i log di accesso** legge quei log per il periodo, e Data Security li legge da sé prima che OneUptime AI rediga la valutazione: quante letture sono arrivate da chiunque su internet, da account esterni alla tua azienda e da richiedenti che non sa identificare, quanti oggetti sono stati letti e quanto è stato inviato. Chi può vedere chi raggiunge l'archivio vede quali account esterni lo hanno letto; il caso, OneUptime AI e un'esportazione conservano solo i conteggi. Log letti solo in parte non mostrano mai che nessuno ha letto i dati.
- **Di chi erano i dati**: cosa contiene l'archivio, circa quanti record, a chi si riferiscono e dove vivono le persone, secondo i dati e secondo quanto indica una persona. Una persona indica una regione, o ogni Stato degli USA, il Distretto di Columbia, Porto Rico, Guam e le Isole Vergini americane. Una persona indica anche se la tua organizzazione conserva i dati per un'altra organizzazione, come suo fornitore, prestatore di servizi o responsabile del trattamento: solo allora si aggiungono le notifiche che la legge chiede a chi conserva i dati di inviare al loro proprietario.
- **I segreti da ruotare**: ogni segreto trovato nell'archivio mentre era aperto, per tipo e per posizione in cui è stato trovato, mai il suo valore.
- **Le leggi sulle violazioni dei dati che possono applicarsi**: ogni riga della tabella delle leggi sulle violazioni dei dati di OneUptime, con ciò che chiede, a chi, il suo termine conteggiato da quando Sicurezza dei dati ha scoperto l'esposizione, e ciò che una persona verifica ancora prima che la legge si applichi.

La tabella copre gli articoli 33 e 34 del GDPR, gli articoli 33 e 34 dello UK GDPR, la Breach Notification Rule di HIPAA, il requisito 12.10.1 di PCI DSS con accanto le regole pubblicate dei circuiti di pagamento - di Visa, Mastercard e American Express -, la LGPD del Brasile, le DPDP Rules dell'India e le direttive CERT-In, e le leggi sulle violazioni di tutti gli Stati degli USA tranne la Virginia Occidentale, e del Distretto di Columbia, di Porto Rico, di Guam e delle Isole Vergini americane. Per ogni Stato c'è la sua notifica alle persone e, dove la sua legge le chiede a un'azienda, le sue notifiche al procuratore generale o a un altro ufficio dello Stato e alle agenzie di informazioni creditizie, ciascuna letta dal testo della legge. Per un'organizzazione che conserva i dati per un'altra c'è anche la notifica di ogni Stato al proprietario dei dati, con il suo termine come lo fissa la legge - immediatamente, appena possibile, o entro un certo numero di ore o di giorni -, e la notifica di un responsabile del trattamento al suo titolare del trattamento secondo il GDPR e lo UK GDPR e quella di un business associate alla sua covered entity secondo HIPAA. Una notifica che la legge chiede immediatamente è quella che scade per prima. Dove il testo di una legge cambia in un giorno fissato, la tabella ha una riga per ogni testo, e il giorno in cui Sicurezza dei dati ha scoperto l'esposizione decide quale si applica: il testo del Vermont dal 1° gennaio 2027 si applica a un'esposizione scoperta da quel giorno, e il testo precedente a una scoperta prima. Ogni riga rimanda al testo della legge, la sua fonte, e indica il giorno in cui è stata verificata l'ultima volta. Finché nessuno ha detto in quali Stati vivono le persone, le leggi degli Stati sono raggruppate sulla scheda, le notifiche di ogni Stato sotto il suo nome, e a OneUptime AI viene detto solo quante possono applicarsi. Ciò che la tabella non copre - un altro paese; la Virginia Occidentale, la cui legge non è stata letta da una fonte ufficiale; le notifiche al proprietario dei dati, finché nessuno ha detto di chi sono i dati; i circuiti che non pubblicano scadenze; dove è stabilita la tua organizzazione; i tuoi contratti - la valutazione lo dice con parole semplici.

OneUptime AI redige la valutazione come consentono le tue regole IA di Sicurezza dei dati, o quando una persona lo chiede: cosa significa, una notifica all'autorità, una comunicazione alle persone interessate e un riepilogo interno e, dove la tua organizzazione conserva i dati per un'altra, una notifica al proprietario dei dati con il termine di ogni legge e ciò che la legge le chiede di dire (vedi [OneUptime AI in Sicurezza dei dati](/docs/data-security/ai)). Ogni bozza viene confrontata con i fatti della valutazione: una bozza con un numero o una legge che nessuno di essi contiene viene scartata. Non viene inviato nulla da nessuna parte: una notifica è un testo che una persona modifica e copia, e la valutazione e ogni bozza dicono di non essere una consulenza legale.

Vedono la valutazione i lettori del caso che possono leggere anche l'archivio e i suoi risultati, perché nomina ciò che l'archivio contiene. Valutare, redigere, modificare una notifica e indicare dove vivono le persone e di chi sono i dati richiedono anche l'autorizzazione a modificare il caso. Vedi [È stata una violazione dei dati?](/docs/telemetry/security-cases#è-stata-una-violazione-dei-dati) per le schede del caso.

## Avvisi e reperibilità

Con **Genera avvisi** attivo, un problema Critico genera un avviso, intitolato «Data Security:» seguito dal titolo e dall'archivio del problema. L'avviso chiama chi è di reperibilità tramite le proprie regole, come qualsiasi altro avviso (vedi [Avvisi](/docs/alerts/index) e [Reperibilità](/docs/on-call/index)). Un problema ha al massimo un avviso aperto alla volta, per quanto spesso venga valutato. **Gravità avviso** imposta la gravità dell'avviso; se resta vuota, è la più grave del progetto.

Un avviso termina insieme al suo problema: quando il problema non è più aperto - il suo controllo viene superato, oppure una persona lo segna come risolto, ne accetta il rischio o dice che non è un problema - l'avviso viene risolto, e la **Cronologia** del problema lo riporta. Un problema che si riapre genera un nuovo avviso.

Gli avvisi sono disattivati per impostazione predefinita perché la maggior parte dei team vuole vedere un risultato di sicurezza dei dati prima di tutto in un caso di sicurezza. Attivali quando un bucket pubblico di numeri di carta deve svegliare qualcuno.

## Incidenti

Con **Dichiara incidenti** attivo, un problema Critico dichiara un incidente, intitolato come il suo avviso, per una violazione di cui deve occuparsi il tuo processo di gestione degli incidenti: reperibilità, canali del workspace, pagine di stato e un postmortem (vedi [Incidenti](/docs/incidents/index)). Un problema ha al massimo un incidente aperto alla volta. **Gravità incidente** imposta la gravità dell'incidente; se resta vuota, è la più grave del progetto.

Sicurezza dei dati non risolve mai un incidente, nemmeno quando il suo problema è stato risolto: un incidente può avere una pagina di stato e un postmortem, quindi lo chiude chi lo gestisce. Un caso di sicurezza è l'altra via per arrivare a un incidente: **Dichiara incidente** sul caso ne apre uno a esso collegato (vedi [Dichiarare un incidente](/docs/telemetry/security-cases#dichiarare-un-incidente)).

## Proprietari

I proprietari di un archivio sono persone e team, nella pagina **Proprietari** dell'archivio. Sono i destinatari di un problema: ricevono l'email, e **Questo archivio sensibile non ha un proprietario** non viene superato su un archivio sensibile che non ne ha.

Con **Notifica ai proprietari** attivo, ogni valutazione che apre problemi su un archivio invia ai suoi proprietari un'unica email - alle persone che lo possiedono, e ai membri dei team che lo possiedono, fino a 50 - intitolata con il numero di nuovi problemi dell'archivio, come «Data Security: 2 new issues on orders-db». Elenca la gravità e il titolo di ogni nuovo problema e la sensibilità dell'archivio, e rimanda all'archivio. Non contiene mai un campione. La **Cronologia** del problema dice a quanti dei proprietari è stata inviata l'email.

Finché OneUptime AI lavora da sola sui nuovi problemi, l'email attende la sua analisi, fino a 10 minuti, e dà a ogni problema analizzato due righe in più: il suo verdetto e perché, e la via più breve verso la correzione. Ogni proprietario riceve le righe che può leggere: un proprietario che non può leggere il problema non ne riceve, e una riga che si basa su qualcosa che non può leggere viene omessa.

### Regole del proprietario e regole etichette

Le regole impostano proprietari ed etichette al posto tuo, man mano che gli archivi vengono trovati:

| Regola | Dove | Cosa fa |
| --- | --- | --- |
| **Regole del proprietario** | **Sicurezza dei dati → Regole → Regole del proprietario** | Aggiunge utenti e team proprietari a ogni archivio che corrisponde |
| **Regole etichette** | **Sicurezza dei dati → Regole → Regole etichette** | Aggiunge etichette a ogni archivio che corrisponde |

Una regola corrisponde a un archivio in base alle sue etichette, a un pattern del suo nome o della sua descrizione, oppure al **Modello di tag cloud**: un pattern confrontato con ciascuno dei tag cloud dell'archivio, scritti `key=value`. `^team=payments$` corrisponde a ogni archivio con il tag `team=payments`, e `^env=` a ogni archivio con un tag `env`. Un nuovo archivio riceve le regole del progetto nel momento in cui viene trovato, e la **Notifica ai proprietari** di una regola del proprietario dice se i proprietari che aggiunge vengono avvisati. [Regole per etichette e proprietari](/docs/configuration/label-and-owner-rules) spiega come corrisponde ogni regola e quando vengono eseguite le regole.

### I proprietari che OneUptime AI propone

Un archivio senza proprietari può riceverli da OneUptime AI. Legge ciò che indica già un proprietario - i tag cloud dell'archivio, i servizi che lo usano, i proprietari del codice del file che lo dichiara, e chi lo ha modificato o aggiunto - e ne ricava team e persone del tuo progetto. Nulla cambia finché una persona non lo approva in **Proprietari da rivedere**, in **Archivi dati** o in **Sicurezza dei dati → IA**, e i proprietari aggiunti vengono avvisati come qualsiasi proprietario. Quando i proprietari di tre o più archivi si basano su un tag o su un inizio del nome, propone anche la regola del proprietario che mantiene un proprietario al prossimo archivio simile, e che si aggiunge alle **Regole del proprietario** una volta approvata. [OneUptime AI in Sicurezza dei dati](/docs/data-security/ai) dice cosa invia e quando si avvia.

## Flussi di lavoro

**Archivio dati** e **Problema di sicurezza dei dati** sono trigger dei flussi di lavoro, ciascuno con **Alla creazione**, **All'aggiornamento**, **Alla creazione o all'aggiornamento** e **All'eliminazione**. Sceglili nel pannello **Aggiungi trigger**, sotto **Risorse OneUptime**.

- **Problema di sicurezza dei dati → Alla creazione** viene eseguito quando un problema si apre per la prima volta. Leggine la gravità in un blocco **If / Else**, e pubblica quelli Critici in un canale o apri un ticket nel tuo tracker.
- **Problema di sicurezza dei dati → All'aggiornamento**, con **Campi da osservare** impostato sul suo stato, viene eseguito quando un problema viene risolto, accettato o si riapre.
- **Archivio dati → Alla creazione** viene eseguito quando la discovery trova un archivio, per esempio per avvisare un team di ogni nuovo bucket.
- **Archivio dati → All'aggiornamento**, con **Esposizione** e **Sensibilità** in **Campi da osservare**, viene eseguito quando OneUptime rileva che un archivio ora è pubblico, o che contiene dati più sensibili di prima. Osserva **Archiviato** per sapere che un archivio è sparito dal tuo cloud, o che è tornato.

OneUptime esamina ogni archivio di continuo. Ciò che cambia a ogni passaggio avvia solo un flusso di lavoro che osserva proprio quel campo: quando l'archivio è stato visto, letto, scansionato o usato l'ultima volta, quando sarà scansionato di nuovo, quanto contiene, e quando le sue tabelle sono state raccolte l'ultima volta, quante erano e che cosa è stato tralasciato. Un flusso di lavoro senza **Campi da osservare** viene eseguito per ogni altra modifica.

Vedi [Trigger dei flussi di lavoro](/docs/workflows/triggers) per i campi che passa ogni trigger.

## Pull request

Una fuga costa meno da correggere prima del merge. In un repository collegato in **Codice** con le revisioni di produzione attive, la revisione di ogni pull request ha una sezione **Dati sensibili**, letta dal suo diff: codice che scrive dati personali o un segreto nella telemetria, in un log, uno span, una metrica, il messaggio di un'eccezione, la segnalazione di un sistema di tracciamento errori o l'utente o i tag di una sessione registrata, codice di infrastruttura che rende pubblico un archivio o ne disattiva la crittografia, i backup o la registrazione, e migrazioni che aggiungono colonne per dati personali, password o dati di carte. Ogni punto nomina il controllo di Sicurezza dei dati che la modifica non supererebbe una volta rilasciata, e i tuoi tipi di dati vengono letti dai loro indizi nel nome, come li leggono le scansioni. Vedi [Revisione di produzione delle pull request](/docs/ai/ai-agent#revisione-di-produzione-delle-pull-request).

Ciò che sa Sicurezza dei dati rende questi punti più precisi, nel commento di un repository privato e, in Codice, per chi può leggere tutti i risultati di Sicurezza dei dati: dove la telemetria del servizio ha contenuto lo stesso tipo di dati negli ultimi 7 giorni - o, per il codice di un'app web o mobile, le riproduzioni delle sessioni della sua applicazione RUM - la regola di pulizia che lo maschera all'ingestione, e l'archivio che è una risorsa, con la sua sensibilità. Per una migrazione, solo in un repository privato, il punto nomina l'archivio in cui si trova la tabella, cosa contiene quell'archivio, se l'archivio è raggiungibile dall'esterno o non è crittografato a riposo, e le colonne della tabella in cui è già stato trovato lo stesso tipo di dati. Un archivio segnato come **Pubblico per scelta** non dà alcun punto per il fatto di essere pubblico. Il commento di un repository pubblico dice solo ciò che mostra il diff.

**Fughe rilevate prima del merge**, in **Impostazioni del progetto → IA → Risultati IA**, conta le fughe che le revisioni hanno intercettato nelle pull request, corrette lì o non ancora, accanto ai problemi che le scansioni hanno aperto sugli stessi controlli dopo il rilascio del codice.

## OneUptime AI

Due azioni su un problema chiedono aiuto a OneUptime AI. Entrambe inviano a OneUptime AI il titolo e la gravità del problema, il nome, il tipo e la regione dell'archivio, la sua sensibilità e i suoi tipi di dati, ciascuno con il suo nome (i tuoi con il nome che gli hai dato), la prova, perché il controllo è importante e i passaggi che lo correggono - mai i campioni di un risultato. Per un problema di telemetria inviano anche dove è stato trovato ogni tipo di dati: il tipo di dati e l'attributo, il corpo del log o il prompt in cui si trova, mai un campione né un record. Entrambe rispettano gli interruttori e i limiti di OneUptime AI del progetto. Cosa invia ciascuna, cosa non invia mai e il modello su cui viene eseguita sono in [OneUptime AI in Sicurezza dei dati](/docs/data-security/ai).

- **Analizza il problema**, in cima alla pagina del problema, fa scrivere a OneUptime AI la sua analisi: se il problema è reale, cosa mette a rischio, cosa romperebbe la correzione e la via più breve verso la correzione (vedi [Controlli e problemi di Sicurezza dei dati](/docs/data-security/checks-and-issues)). Invia anche chi può raggiungere l'archivio - ogni concessione e all'incirca quando è stata usata l'ultima volta, e i servizi visti usarlo -, le copie dei suoi dati in altri archivi, i suoi casi di sicurezza, l'azione di risposta che corregge il problema, il repository e i file che dichiarano l'archivio, e quanti proprietari ha, mai chi sono. L'analisi viene conservata sul problema, il suo verdetto nella **Cronologia** del problema. Né ciò che è stato inviato né la risposta vengono conservati in **Impostazioni del progetto → IA → Attività IA**, che ogni Membro del progetto e Visualizzatore può leggere: quella riga dice solo che la chiamata è avvenuta e quanto è costata. Chiunque possa leggere il problema può chiederla, e **Spiega con l'IA** tramite l'API e il server MCP risponde con la stessa analisi.
- **Correggi con l'IA** chiede a OneUptime AI di correggere il problema nel tuo codice di infrastruttura - Terraform, CloudFormation, Bicep o simili - con la modifica più piccola che fa superare il controllo, e di aprire una pull request. Per un problema di telemetria chiede invece una modifica al codice del servizio che scrive i dati, in ogni punto in cui sono stati trovati: omettere il valore, oppure mascherarlo o calcolarne l'hash prima che finisca nei log o su uno span. Richiede che il repository che contiene il codice di infrastruttura dell'archivio (o il codice del servizio, per un problema di telemetria) sia collegato in **Codice**: sceglilo in **Repository** quando puoi richiederla in più di uno. La pull request compare in **Codice** (vedi [Codice](/docs/ai/ai-agent)). Possono richiederla i Membri della sicurezza e i ruoli superiori, in un repository che possono modificare in **Codice**, come richiede chiedere all'IA in quel punto: un ruolo di sicurezza da solo non legge né modifica alcun repository, quindi dai al loro team anche **Read Code Repository** e **Edit Code Repository**. Quando l'IA non può lavorare ora (è disattivata, il progetto ha esaurito i crediti IA, ha raggiunto i limiti giornalieri o nessun Runner è online), Correggi con l'IA dice cosa sistemare e non avvia nulla. Per un problema nella telemetria di un servizio, mostra prima una sola pull request per tutte le fughe del servizio, con il punto in cui i suoi record dicono che ognuna viene scritta - mai un valore -, e dove i dati vengono scritti in più di tre punti aggiunge invece un passaggio di oscuramento con un test: vedi [Correggerlo nel codice](/docs/data-security/telemetry#correggerlo-nel-codice).

OneUptime AI lavora anche da sola su ogni nuovo problema, come consentono le tue regole IA: vedi [OneUptime AI nella sicurezza dei dati](/docs/data-security/ai).

### Chiedi all'IA

**Chiedi all'IA** legge la Sicurezza dei dati e vi agisce con la tua approvazione. In qualsiasi pagina della Sicurezza dei dati, chiedi quali archivi contengono numeri di carta, cosa correggere per primo o quali archivi potrebbe raggiungere un ruolo se trapelasse; nella pagina di un archivio o di un problema legge prima quel record. Legge con questi strumenti, eseguiti con i tuoi permessi:

| Strumento | Cosa legge |
| --- | --- |
| `query_data_stores` | Gli archivi, i più rischiosi per primi, per sensibilità, tipo di dati, esposizione, provider o nome - oppure un archivio con ciò che è stato trovato e dove, chi può raggiungerlo e i suoi problemi aperti |
| `query_data_security_issues` | I problemi, i più rischiosi per primi, per stato, gravità, archivio o controllo - oppure un problema con la sua prova e la correzione per il suo cloud |
| `query_data_store_access` | Chi può raggiungere un archivio, oppure ogni archivio che un principal può raggiungere |

Leggono tipi di dati, posizioni e conteggi, mai i campioni di un rilevamento, mascherati o no. Altri due leggono ciò su cui lavora OneUptime AI: `query_data_security_proposals` elenca ciò che propone, e i tipi di dati che ha trovato e che le scansioni non cercano ancora, ciascuno con il modo in cui è stato provato e i campi in cui si trova, mai un valore; `draft_data_security_rule` scrive una regola dalla tua frase e dice quali archivi copre oggi. Non salva nulla.

Chiedi all'IA fa ciò che fanno i pulsanti della Sicurezza dei dati, ciascuno apportando esattamente la modifica che apporta il suo pulsante, a tuo nome e con i tuoi permessi:

| Azione | Cosa fa | Ti chiede prima |
| --- | --- | --- |
| `scrub_data_security_finding` | **Ripulisci** su un rilevamento nella telemetria: la sua regola di pulizia provata e precisa | In **Chiedi prima di agire**, e in ogni modalità quando qualcosa legge ciò che nasconde |
| `judge_data_security_finding` | **Conferma**, o **Non sensibile** con il tuo motivo, e lo stesso per i rilevamenti simili | **Non sensibile** in ogni modalità; **Conferma** in ogni modalità quando un problema critico avvisa qualcuno nel tuo progetto |
| `change_data_security_issue` | **Accetta il rischio** con il tuo motivo e una data di fine, **Non è un problema** con il tuo motivo, **Riapri** o **Assegna** | **Accetta il rischio** e **Non è un problema** in ogni modalità |
| `set_data_store_owners` | Aggiunge o rimuove i proprietari di un archivio | In ogni modalità |
| `save_data_security_rule` | Salva una regola di residenza, del proprietario o delle etichette scritta dalla tua frase, e applica una regola del proprietario o delle etichette agli archivi che copre oggi | In ogni modalità |
| `respond_on_data_store` | Un'azione di risposta tramite la connessione cloud dell'archivio, come **Blocca l'accesso pubblico** | In ogni modalità |
| `fix_data_security_issue_with_ai` | **Correggi con l'IA**: una pull request che qualcuno esamina e unisce. Una correzione già in arrivo non viene avviata due volte | In **Chiedi prima di agire** |
| `decide_data_security_proposal` | **Approva** o **Ignora** ciò che propone OneUptime AI. Un tipo di dati trovato si aggiunge dal suo modulo in **Impostazioni → Tipi di dati**, quindi qui può solo essere rifiutato | In ogni modalità |

Ogni azione mostra prima una scheda che dice, con parole semplici, cosa cambia, cosa smette di funzionare e quanto costa. In **Chiedi prima di agire** consenti o salti ogni azione. In **Esecuzione automatica**, le azioni qui sopra che chiedono in ogni modalità ti aspettano comunque: cambiano chi può raggiungere i tuoi dati, fanno smettere di contare un rilevamento o un problema, cambiano chi viene avvisato di un archivio, o lascerebbero che OneUptime AI approvi la propria proposta. I nomi degli archivi, le posizioni dei rilevamenti e le prove arrivano dai tuoi cloud e da chiunque vi scriva, quindi Chiedi all'IA non agisce mai perché un testo del genere glielo chiede, e ogni azione viene ricontrollata, con i tuoi permessi, quando viene eseguita.

## Chiudere un'esposizione

Due modifiche chiudono l'esposizione di un archivio cloud, ciascuna tramite la connessione cloud dell'archivio con **Risposta di sicurezza dei dati** attivata (vedi [Configurare Sicurezza dei dati](/docs/data-security/setup#lasciare-che-sicurezza-dei-dati-chiuda-unesposizione)), e altre sei attivano un'impostazione che protegge un archivio, solo dal suo problema:

- **Blocca l'accesso pubblico**, su un bucket S3, un account di archiviazione Azure o un bucket Cloud Storage.
- **Revoca la condivisione**, su uno snapshot RDS, oppure sugli snapshot manuali condivisi di un database RDS, di un cluster Aurora o di un cluster DocumentDB.
- **Attiva il controllo delle versioni**, **Attiva l'eliminazione temporanea**, **Disattiva le ACL degli oggetti**, **Attiva l'accesso uniforme**, **Richiedi il trasferimento sicuro** e **Attiva il ripristino point-in-time**, sugli archivi che [Correggi da qui](/docs/data-security/checks-and-issues#correggi-da-qui) elenca.

Una persona ne esegue una da un problema aperto che risolve, con **Correggi da qui** (vedi [Controlli e problemi di Sicurezza dei dati](/docs/data-security/checks-and-issues#correggi-da-qui)). Un playbook di Security Operations le esegue come passi della categoria **Contenimento**, **Blocca l'accesso pubblico agli archivi dati** e **Revoca la condivisione degli archivi dati**: su ogni archivio dati di cui tratta il caso, al massimo 10, ciascuno un passo che parte con **Richiede approvazione** attivo. Un archivio contrassegnato come **Pubblico per scelta** non viene mai bloccato. In entrambi i casi la cronologia dell'archivio dice cosa è stato fatto, e l'archivio viene subito controllato di nuovo, così il problema si risolve quando la modifica ha avuto effetto.

Il modello di playbook **Chiudere un'esposizione di dati** risponde ai casi che apre Sicurezza dei dati: invia un'email ai proprietari dell'archivio, blocca l'accesso pubblico e revoca la condivisione quando una persona approva ciascun passo, e aggiunge al caso la checklist della risposta come attività - chi ha letto i dati mentre erano esposti, se si tratta di una violazione da notificare, quali segreti ruotare e cosa scrivere alla chiusura del caso. Aggiungilo da **Crea da modello** tra i playbook del progetto. La scheda **È stata una violazione dei dati?** del caso risponde a ciascuna di queste attività (vedi [È stata una violazione dei dati?](#è-stata-una-violazione-dei-dati)).

## API, Terraform e MCP

Tutto ciò che conserva Sicurezza dei dati è un record dell'API di OneUptime, letto con gli stessi permessi della dashboard (vedi il [Riferimento API](/docs/api-reference/api-reference)):

| Record | Percorso API |
| --- | --- |
| Archivi dati, le loro cronologie, i loro risultati, chi può raggiungerli e ogni identità che può farlo | `/data-store`, `/data-store-feed`, `/data-store-finding`, `/data-store-access`, `/data-security-identity` |
| Problemi, le loro cronologie, le loro pull request collegate e i flussi di dati | `/data-security-issue`, `/data-security-issue-feed`, `/data-security-issue-pull-request`, `/data-security-flow` |
| Scansioni | `/data-security-scan` |
| Tipi di dati personalizzati, impostazioni dei controlli, impostazioni di conformità e regole di residenza | `/data-security-custom-data-type`, `/data-security-check-setting`, `/data-security-compliance-setting`, `/data-security-residency-rule` |
| Le impostazioni del progetto | `/data-security-setting` |
| Proprietari, regole del proprietario e regole etichette | `/data-store-owner-user`, `/data-store-owner-team`, `/data-store-owner-rule`, `/data-store-label-rule` |
| Ciò che OneUptime AI propone per un problema, e perché ha agito o no su uno | `/data-security-ai-proposal`, `/data-security-ai-decision` |

Alcune risposte vengono calcolate su richiesta invece di essere conservate. Ognuna è una `POST`. Una chiave API ottiene ciò che i suoi permessi e le sue etichette le lasciano leggere. Ciò che richiede una persona, come approvare una modifica proposta da OneUptime AI, rifiuta una chiave API e lo dice.

| Percorso | Cosa fa | Chi può chiamarla |
| --- | --- | --- |
| `/data-security/overview` | I dati della Panoramica: archivi per sensibilità e categoria, problemi aperti per gravità, i problemi più rischiosi e gli ultimi 30 giorni di problemi | Una persona o una chiave API |
| `/data-security/compliance` | Il punteggio e i requisiti di ogni framework | Una persona o una chiave API |
| `/data-security/resource-scope` | Gli archivi dati di una risorsa - un cluster Kubernetes, un host Docker o Podman, un database, un servizio o una risorsa cloud - e la risorsa di cui seguono gli interruttori di conformità | Una persona o una chiave API |
| `/data-security/resource-compliance` | I framework di una risorsa: i loro punteggi per i suoi archivi, e ciò che è disattivato per essa | Una persona o una chiave API |
| `/data-security/record-of-processing` | Il registro dei trattamenti del GDPR, una riga per ogni archivio che contiene dati personali. Un archivio che OneUptime conserva per la tua sicurezza ha un oggetto `declared`: la sua finalità e la sua conservazione, e chi può leggerlo | Una persona o una chiave API |
| `/data-store/<id>/declared` | Ciò che il registro dice di un archivio che OneUptime conserva per la tua sicurezza: cosa contiene, perché, per quanto tempo e chi può leggerlo | Una persona o una chiave API |
| `/data-store/<id>/scan-now` | **Scansiona ora**: campiona subito il contenuto dell'archivio | Una persona o una chiave API |
| `/data-store/<id>/check-now` | **Controlla ora**: rilegge la configurazione dell'archivio ed esegue i suoi controlli | Una persona o una chiave API |
| `/data-store-finding/<id>/scrub` | **Ripulisci** su un risultato della telemetria | Una persona |
| `/data-store-finding/<id>/drop-metric-impact` | Cosa scarterebbe **Scarta questa metrica** per un risultato nel nome di una metrica: quante metriche, e i monitor, le dashboard, gli SLO e le regole di registrazione che le leggono | Una persona o una chiave API |
| `/data-store-finding/<id>/drop-metric` | **Scarta questa metrica**: una regola della pipeline delle metriche che scarta per sempre i nuovi punti dati di quelle metriche del servizio. Riceve `{"confirmDataLoss": true}` | Una persona |
| `/data-security-issue/<id>/explain` | **Spiega con l'IA**: l'analisi di un problema da parte di OneUptime AI, come la scrive **Analizza il problema**. Restituisce l'analisi conservata sul problema quando nulla di ciò su cui si basa è cambiato, altrimenti ne scrive una nuova; `{"force": true}` ne scrive una nuova, come **Analizza di nuovo** | Una persona |
| `/data-security-issue/<id>/analysis` | L'analisi conservata sul problema, come puoi leggerla. Non chiede mai nulla a OneUptime AI | Una persona o una chiave API |
| `/data-security-issue/<id>/fix-with-ai` | **Correggi con l'IA** su un problema | Una persona |
| `/data-store/<id>/response-actions` | Quali azioni di risposta l'archivio può eseguire ora, e perché no | Una persona o una chiave API |
| `/data-store/<id>/respond` | Un'azione di risposta sull'archivio, come **Blocca l'accesso pubblico** o **Attiva il controllo delle versioni**, con il problema da cui è stata eseguita | Una persona |
| `/data-security-ai-proposal/<id>/approve` | **Approva** su una modifica proposta da OneUptime AI, che la fa con le tue autorizzazioni. Riceve il `expectedPlanFingerprint` della proposta che ti è stata mostrata, e rifiuta una che è cambiata da allora | Una persona |
| `/data-security-ai-proposal/<id>/dismiss` | **Ignora la proposta**, con `{"reason": "..."}`, che viene aggiunto alla cronologia del problema | Una persona |
| `/data-security-ai-proposal/<id>/undo` | **Annulla** su una modifica fatta da OneUptime AI: viene annullata, e l'archivio viene controllato di nuovo | Una persona |
| `/security-case/<id>/exposure-assessment` | La valutazione dell'esposizione di un caso di sicurezza, così come puoi leggerla: ciò che semplice codice ricava dall'archivio a cui si riferisce, e il resoconto di OneUptime AI | Una persona o una chiave API |
| `/security-case/<id>/exposure-assessment/assess` | **Valuta questa esposizione**: avvia la valutazione del caso, dell'archivio che `{"dataStoreId": "..."}` indica quando il caso riguarda più di un archivio | Una persona |
| `/security-case/<id>/exposure-assessment/draft` | **Redigi con OneUptime AI**: OneUptime AI redige ogni parte che nessuna persona ha modificato. Non viene inviato nulla | Una persona |
| `/security-case/<id>/exposure-assessment/edit` | Una parte con le parole di una persona, come `{"part": "regulatorNotice", "markdown": "..."}`, che non viene mai più redatta | Una persona |
| `/security-case/<id>/exposure-assessment/people` | Dove vivono le persone a cui si riferiscono i dati, come `{"places": ["EEA", "GB"]}`; una lista vuota ritira la risposta | Una persona |
| `/security-case/<id>/exposure-assessment/held-for` | Se la tua organizzazione conserva i dati per un'altra organizzazione, `{"forAnother": true}` o `false`; `null` ritira la risposta | Una persona |

Il [provider Terraform](/docs/terraform/index) ha una risorsa per ogni tipo di record che crei - archivi dati che aggiungi tu, tipi di dati personalizzati, impostazioni dei controlli, impostazioni di conformità, regole di residenza, regole del proprietario e regole etichette - che prende il nome dal record, come `oneuptime_residency_rule`.

Il [server MCP](/docs/ai/mcp-server) ha strumenti per creare, leggere, elencare, aggiornare, eliminare e contare questi record: Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Custom Data Type, Check Setting, Compliance Setting, Residency Rule e Data Security Setting. Un assistente IA può allora chiedere, con i tuoi permessi, quali archivi contengono numeri di carta, o cosa è aperto su un bucket. Ha anche [le azioni di Chiedi all'IA](#chiedi-allia), una chiamata ciascuna, e ciascuna apporta esattamente la modifica che apporta il suo pulsante, a tuo nome. Il server MCP non può mostrare una scheda a nessuno, quindi un'azione per cui Chiedi all'IA chiede in ogni modalità lì viene rifiutata: la risposta dice perché e nomina la pagina di OneUptime in cui apporti la modifica. Allo stesso modo viene rifiutata una scrittura su uno di questi record che apporta la stessa modifica, come lo `status` di un problema impostato su `Accepted` tramite `update_data_security_issue`, un tipo di dati disattivato o una posizione esclusa dalle scansioni di un archivio; ogni altro campo cambia come prima.

## Passaggi successivi

:::cards
- [Casi di sicurezza e playbook (SOAR)](/docs/telemetry/security-cases): Gestisci i casi che apre Sicurezza dei dati.
- [Regole per etichette e proprietari](/docs/configuration/label-and-owner-rules): Come corrispondono le regole, e quando vengono eseguite.
- [Trigger dei flussi di lavoro](/docs/workflows/triggers): Esegui un flusso di lavoro quando si apre un problema o viene trovato un archivio.
- [Controlli e problemi di Sicurezza dei dati](/docs/data-security/checks-and-issues): Cosa significa ogni problema, e come correggerlo.
:::
