# Microsoft Teams

Collega OneUptime a Microsoft Teams per pubblicare nei tuoi canali e nelle tue chat incidenti, avvisi, episodi, manutenzioni programmate, monitor e aggiornamenti di reperibilità, dare a ogni incidente un canale tutto suo e lasciare che i responder agiscano da Teams: riconoscere, risolvere, aggiungere note, chiamare la reperibilità, dichiarare incidenti e fare domande a OneUptime AI.

:::cards
- [Collegare Microsoft Teams](#collegare-microsoft-teams): Il consenso dell'amministratore, il tuo accesso e l'app in ogni team.
- [Chiedere a tutti di collegare il proprio account](#chiedere-a-tutti-di-collegare-il-proprio-account): Scrivi in un colpo solo a tutti i membri che non hanno ancora collegato il proprio account.
- [Regole di notifica](#regole-di-notifica): Decidi quali eventi vengono pubblicati dove, e quali hanno un canale tutto loro.
- [Parlare con il bot di OneUptime](#parlare-con-il-bot-di-oneuptime): Comandi, domande e moduli in una chat con il bot.
- [Tag di reperibilità](#tag-di-reperibilità): Mantieni il tag di un team uguale a chi è reperibile, e chiamalo.
- [Agire su incidenti, avvisi ed eventi da Microsoft Teams](#agire-su-incidenti-avvisi-ed-eventi-da-microsoft-teams): I pulsanti delle schede di OneUptime.
:::

## Come funziona

```mermaid title="Da un evento in OneUptime a una scheda in Microsoft Teams"
flowchart TB
    event["Un incidente, un avviso o un evento<br/>viene creato o cambia"] --> rules{"Regole di notifica<br/>le cui condizioni corrispondono"}
    rules -->|"Un canale<br/>per ciascuno"| own["Un canale tutto suo<br/>nel team che scegli"]
    rules -->|"Pubblicare in un canale<br/>o in una chat esistente"| existing["I tuoi canali e le tue chat"]
    own --> card["Una scheda con pulsanti"]
    existing --> card
    card -->|"Un responder ne preme uno"| change["La modifica avviene in OneUptime,<br/>a nome di quel responder"]
```

Tre cose rendono tutto possibile:

- **Il collegamento del progetto**, fatto una volta: un amministratore di Microsoft 365 dà il consenso all'app di OneUptime per la tua organizzazione.
- **L'app di OneUptime in ogni team** in cui vuoi le notifiche. Microsoft consente al bot di pubblicare solo in un team a cui è stato aggiunto.
- **Il collegamento di ogni persona**: il suo account Microsoft Teams collegato al suo account OneUptime. Pulsanti, comandi e reazioni agiscono a nome di quella persona, con i suoi permessi nel progetto.

Un'organizzazione Microsoft 365 può essere collegata a più di un progetto, per esempio produzione e staging. Il pulsante di una scheda agisce nel progetto per cui la scheda è stata inviata, per esempio il progetto dell'incidente a cui si riferisce. Un messaggio al bot agisce nel progetto del canale in cui viene inviato, per esempio il canale di un incidente, altrimenti nell'unico progetto in cui è collegato l'account Microsoft Teams di chi lo invia. Quando niente lo indica, il bot chiede a quella persona quale progetto intende, con un pulsante per ogni progetto di cui fa parte, e prosegue lì appena sceglie. In una conversazione con OneUptime AI, la scelta vale per le domande successive finché non passa un'ora senza nessuna, e le risposte dicono da quale progetto vengono. Entro quell'ora, **Ask in another project** ripete l'ultima domanda di quella persona in un altro dei suoi progetti: subito se ne ha solo un altro, altrimenti dopo averle chiesto quale. In una chat personale, il bot lo offre come pulsante accanto alla casella di scrittura.

## Prima di iniziare

- **Un ruolo che può collegare il progetto:** **Proprietario del progetto**, **Amministratore del progetto** o **Membro del progetto**. Disinstallare richiede **Proprietario del progetto** o **Amministratore del progetto**.
- **Un amministratore di Microsoft 365** che conceda il consenso dell'amministratore, una volta per tutta l'organizzazione.
- **Il piano Growth su OneUptime Cloud** per le regole di notifica e i riepiloghi. Vedi [Regole di notifica sotto il piano Growth](#regole-di-notifica-sotto-il-piano-growth).
- **Su un server self-hosted,** prima un bot di Teams configurato per esso. Vedi [Integrazione Microsoft Teams](/docs/self-hosted/microsoft-teams-integration).

## Collegare Microsoft Teams

:::steps
### Concedere il consenso dell'amministratore

Vai in **Impostazioni del progetto** > **Area di lavoro** > **Microsoft Teams** e fai clic su **Concedi consenso amministratore**. Un amministratore di Microsoft 365 accede e autorizza l'app di OneUptime per l'organizzazione. La scheda poi dice **Admin Consent Completed** e nomina l'organizzazione, per esempio Contoso (contoso.onmicrosoft.com). Finché nessun workspace è collegato, la sezione **Area di lavoro** dei menu Incidenti, Avvisi, Manutenzione programmata, Monitor e Reperibilità contiene **Collega un'area di lavoro**, che porta anch'esso qui.

### Collegare il tuo account

Fai clic su **Connect with Microsoft Teams** e accedi con il tuo account di lavoro. OneUptime legge i team della tua organizzazione; **Visualizza team** li elenca.

### Aggiungere l'app di OneUptime a ogni team (obbligatorio)

Collegare il tuo account da solo non basta. Microsoft consente al bot di OneUptime di pubblicare solo in un team a cui è stato aggiunto, quindi fallo per ogni team in cui vuoi le notifiche:

- In Microsoft Teams, fai clic su "..." accanto al **nome del team** (non al nome del canale).
- Scegli **Manage team** > **Apps** > **More apps**, cerca **OneUptime** e fai clic su **Add**.

Su OneUptime Cloud, **Apri lo store di Teams** apre l'app nello Store di Microsoft Teams, dove **Add to a team** fa lo stesso. Su un server self-hosted, installa invece il pacchetto di **Scarica lo zip del manifest dell'app**: solo quello contiene il bot del tuo server. Se una notifica di prova segnala che l'app di OneUptime non è installata nel team, è questo il passaggio saltato.

### Collegare tutti gli altri

Ogni persona collega il proprio account Microsoft Teams in **Impostazioni utente** > **Area di lavoro** > **Microsoft Teams** con **Connect my account with Microsoft Teams**, per agire sugli incidenti e ricevere messaggi diretti a proprio nome. Quella sezione compare non appena il progetto è collegato a Microsoft Teams. Per coinvolgere un intero team in una volta sola, vedi [Chiedere a tutti di collegare il proprio account](#chiedere-a-tutti-di-collegare-il-proprio-account).

### Aggiungere una regola di notifica

Vai in **Incidenti** > **Area di lavoro** > **Microsoft Teams**. La sezione **Area di lavoro** elenca solo gli spazi di chat che il tuo progetto ha collegato, quindi **Microsoft Teams** vi compare non appena è collegato. Crea una regola, per esempio una che pubblica in un canale di Teams quando viene creato un incidente, poi fai clic su **Testa la regola** nella sua riga.
:::

> [!NOTE]
> Installare OneUptime per te stesso, o aggiungerlo a una chat, è un'installazione diversa e non gli permette di pubblicare nei canali di un team. I **canali privati** richiedono l'app aggiunta al canale stesso: apri il canale > "..." > **Manage channel** > **Apps** > **Add an app**. I **canali condivisi** non possono ricevere notifiche: Microsoft Teams non supporta i bot nei canali condivisi.

## Chiedere a tutti di collegare il proprio account

Nessuno può collegare l'account Microsoft Teams di un'altra persona, nemmeno un amministratore: ognuno accede al proprio. Per coinvolgere un intero team, un **Proprietario del progetto** o un **Amministratore del progetto** chiede a tutti in una volta di collegare il proprio account, in **Impostazioni del progetto** > **Area di lavoro** > **Microsoft Teams**. La scheda **Members' Microsoft Teams accounts** indica quanti membri hanno collegato il proprio account. Con **Ask everyone to connect**, il bot di OneUptime invia un messaggio a ogni membro che non l'ha ancora fatto, con un pulsante **Connect Microsoft Teams account** che collega il suo account con un clic.

- **Chi riceve un messaggio.** Ogni membro del progetto che non ha collegato il proprio account Microsoft Teams e si trova in un team a cui è stata aggiunta l'app di OneUptime, trovato lì tramite il suo indirizzo email o il nome dell'entità utente. Chi ha ricevuto la richiesta nelle ultime 24 ore non la riceve di nuovo, quindi chiedere ancora il giorno dopo la ricorda solo a chi non ha ancora collegato il proprio account.
- **Cosa dice la scheda.** A che punto sono i messaggi mentre vengono inviati, poi chi ha fatto la richiesta e quanti membri hanno ricevuto un messaggio. I membri che OneUptime non ha trovato sono indicati per nome nella scheda: aggiungi l'app al loro team, oppure chiedi loro di collegare il proprio account da soli in **Impostazioni utente** > **Area di lavoro** > **Microsoft Teams**.
- **Cosa collega il pulsante.** L'account Microsoft Teams di chi lo preme ed effettua l'accesso, al proprio account OneUptime. Un messaggio inoltrato a qualcun altro non collega nulla al membro a cui era stato inviato.

## Regole di notifica

Una regola di notifica dice quali eventi vengono pubblicati in Microsoft Teams, e dove. Ogni prodotto ha le sue regole, in **Area di lavoro** > **Microsoft Teams** nel suo menu:

| Prodotto | Schede della sua pagina **Microsoft Teams** |
| --- | --- |
| **Incidenti** | **Incidenti**, **Episodi di incidenti**, **Riepilogo** |
| **Avvisi** | **Avvisi**, **Episodi di avvisi**, **Riepilogo** |
| **Manutenzione programmata** | Un elenco di regole |
| **Monitor** | Un elenco di regole |
| **Reperibilità** | Un elenco di regole |
| **SLOs** | Un elenco di regole |

Creare una regola passa per un massimo di cinque passaggi:

| Passaggio | Cosa imposti |
| --- | --- |
| **Base** | **Nome della regola** e **Descrizione della regola**. |
| **Condizioni** | A quali eventi si applica la regola, per esempio per gravità, stato, etichetta, monitor o parole nel titolo. Vengono verificate quando un evento viene creato e di nuovo a ogni aggiornamento che OneUptime pubblica su di esso, quindi una regola per gli incidenti riconosciuti agisce quando un incidente viene riconosciuto. Una nuova regola vale per ogni evento, per esempio **Tutti gli incidenti**. Per restringerla, scegli **Solo gli incidenti che soddisfano le condizioni** e aggiungi le condizioni. Con due o più, **Condizione di corrispondenza** dice se devono corrispondere tutte o ne basta una. |
| **Destinazione** | Dove pubblica: un canale esistente di un team che scegli, le chat che scegli, un canale per ogni incidente (o avviso, episodio, evento, monitor o policy di reperibilità) creato in un team che scegli, o più di questi insieme. Sotto il passaggio, **Cosa fa questa regola** lo dice a frasi, come la scheda della regola. |
| **Aggiornamenti** | Solo incidenti, avvisi, episodi, eventi di manutenzione, policy di reperibilità e casi di sicurezza: quali aggiornamenti la regola pubblica dopo il primo messaggio del record. **Ogni aggiornamento** li pubblica tutti, e una nuova regola parte da questa scelta, tranne quella di una policy di reperibilità. **Solo aggiornamenti chiave** pubblica quelli che contano di più, che il passaggio elenca per ogni tipo di record: per un incidente, la sua risoluzione o riapertura, i cambiamenti di gravità, le note pubbliche e il post-mortem; per una policy di reperibilità, chi è reperibile ora e quando non lo è nessuno, da cui parte una nuova regola di policy di reperibilità; per un caso di sicurezza, i nuovi casi e gli aumenti di priorità, le approvazioni richieste, gli obiettivi di risposta e i casi che OneUptime AI affida alle persone. **Scegli gli aggiornamenti** ti permette di spuntarli uno per uno, tra cui le modifiche ai campi personalizzati di un incidente o di un avviso e i promemoria che un record è ancora aperto. Qualunque cosa scegli, la regola pubblica il primo messaggio del record, e una videochiamata quando ne inizia una. Un caso di sicurezza non ha un primo messaggio: la sua regola pubblica solo le notifiche che sceglie. Vedi [Messaggi di reperibilità](#messaggi-di-reperibilità). |
| **Video Call** | Solo incidenti e avvisi: avvia una chiamata per ciascuno. Vedi [Videochiamate](/docs/workspace-connections/video-calls). |

Ogni condizione si legge come una frase: il campo, come si confronta e il valore. I valori da scegliere vengono dagli elenchi del progetto, come i suoi stati, le gravità, le etichette e i monitor. Una regola di reperibilità sceglie le sue policy in **Policy di reperibilità**, che continua a corrispondere a una policy anche dopo che è stata rinominata, mentre **Nome della policy di reperibilità** cerca parole nel nome di una policy. Ogni tipo di evento che ha proprietari ha una condizione sul proprietario, come **Proprietario dell'incidente**: scegli persone e team, e corrisponde alle persone e ai team registrati come proprietari dell'evento. Far parte di un team proprietario dell'evento non conta. Un nuovo incidente, avviso, episodio, evento di manutenzione, monitor o policy di reperibilità viene confrontato con i proprietari e le etichette con cui viene creato, chiunque li aggiunga — il suo modulo, le sue regole del proprietario e delle etichette, la persona che l'ha creato, il suo monitor o la regola di raggruppamento che l'ha aperto — così il suo messaggio di creazione raggiunge i canali indicati da una regola del genere, e ciò che se ne dice nel frattempo segue quel messaggio. Un proprietario aggiunto in seguito fa corrispondere la regola da quell'aggiornamento in poi, e una regola che crea canali crea il canale in quel momento. Un valore archiviato, come una gravità o una policy di reperibilità, non viene proposto per una nuova condizione. Una regola che ne ha già uno lo mantiene, contrassegnato come **Archiviato**, e continua a corrispondere agli eventi che lo hanno. Un valore che il progetto non ha più, come una gravità o una policy eliminata, o una persona che se n'è andata, resta nella condizione: la scheda della regola e il suo passaggio **Condizioni** mostrano **Non più in questo progetto**, e lì puoi toglierlo. Sotto una condizione **Nome della policy di reperibilità**, il passaggio indica a quali policy corrispondono ora le sue parole, e **Usa invece «Policy di reperibilità»** la trasforma in una condizione **Policy di reperibilità** con quelle policy, che continua a trovarle anche dopo che sono state rinominate.

Una regola degli SLO pubblica le modifiche della policy del budget di errore di uno SLO: quando lo SLO entra in un livello, torna a uno meno grave o esce da tutti i livelli, e quando le sue distribuzioni vengono congelate o di nuovo consentite. Pubblica solo in canali e chat esistenti, perché uno SLO non ha un canale tutto suo. Vedi [Pubblicare in Slack, Microsoft Teams, Mattermost e Matrix](/docs/slo/error-budget-policy#pubblicare-in-slack-microsoft-teams-mattermost-e-matrix).

Un canale creato dalla regola prende il nome dal suo record: l'incidente INC-42 riceve `inc-42`, l'avviso ALT-7 riceve `alt-7` e, in un progetto senza prefissi di numero, l'incidente 42 riceve `incident-42`. Il testo in **Prefisso del nome del canale** va davanti, quindi `prod-` dà `prod-inc-42`, e il modulo mostra il nome mentre scrivi. Per un evento di manutenzione, il prefisso prende il posto del suo prefisso di numero: SM-5 riceve `sm-5` e `maint-` dà `maint-5`. OneUptime mantiene lettere, numeri, spazi, `-` e `_`, fino ai 50 caratteri che Microsoft Teams accetta. Se il team ha già un canale con quel nome, come quello di un altro progetto o uno eliminato negli ultimi 30 giorni, OneUptime aggiunge `-2`, `-3` e così via.

Una regola crea il suo canale la prima volta che un evento le corrisponde: quando l'evento viene creato, o più tardi, quando un aggiornamento lo fa corrispondere mentre è ancora aperto. Una regola per gli incidenti riconosciuti crea il canale quando l'incidente viene riconosciuto. Microsoft Teams mostra i canali di un team a tutti i suoi membri, quindi OneUptime non aggiunge nessuno a un canale uno per uno: tutti nel team che scegli possono aprirlo, come dice il modulo della regola sotto **Chi entra nel canale**. Un incidente, un avviso o un episodio privato riceve un canale privato, che vedono solo i suoi membri; aggiungi le persone in Microsoft Teams.

Per coinvolgere chi è reperibile, scegli le pianificazioni di reperibilità sotto **Menziona chi è reperibile**. Quando il canale viene creato, OneUptime vi pubblica un messaggio, subito dopo il primo del record, che menziona con @ chi è reperibile in quelle pianificazioni, così Microsoft Teams invia loro una notifica. Nessuno viene chiamato. OneUptime trova ogni persona nel team dall'account Microsoft Teams che quella persona ha collegato a OneUptime, oppure dal suo indirizzo email. Chi non è nel team non può aprirne i canali, quindi nel messaggio viene invece indicato per nome, con il motivo. In un canale privato, solo i suoi membri possono aprirlo, quindi aggiungi le persone reperibili in Microsoft Teams.

Ogni aggiornamento successivo del record — un cambio di stato, una nota, un nuovo proprietario — viene pubblicato nei suoi canali, e nei canali e nelle chat esistenti indicati dalle sue regole finché le loro condizioni corrispondono, quando una regola che pubblica lì lo sceglie nel suo passaggio **Aggiornamenti**. Fanno eccezione un avviso o un incidente spostato dal suo episodio, e un avviso spostato dall'incidente a cui è collegato: il suo cambio di stato viene pubblicato solo nel suo canale, se ne ha uno, e l'episodio o l'incidente dice in un solo messaggio quanti si sono spostati. Un canale in cui pubblicano le vostre regole, informato di essi ma non dell'episodio o dell'incidente, ne viene informato una volta, in un solo messaggio che li nomina. OneUptime non può archiviare un canale di Microsoft Teams, quindi il canale di una regola resta quando il suo record è chiuso; archivialo o eliminalo in Microsoft Teams.

Un incidente, un avviso, un episodio o un evento di manutenzione con un canale tutto suo ha **Apri in Microsoft Teams** nell'intestazione della sua pagina in OneUptime, accanto ai pulsanti di stato. Apre quel canale in una nuova scheda, nell'app di Microsoft Teams o nel browser. Un record con due canali suoi li elenca entrambi sotto il pulsante. Un record con canali sia in Slack sia in Microsoft Teams ha invece un solo pulsante **Apri canale**, che li elenca tutti. I canali e le chat esistenti in cui pubblicano le tue regole non vengono proposti.

La pagina del record ha anche una scheda **Canale Microsoft Teams**, che dice chi può aprire il canale: tutti nel team oppure, per un canale privato, i suoi membri, che i suoi proprietari aggiungono in Microsoft Teams. OneUptime non cambia chi è in un canale di Microsoft Teams. Per un canale Slack, la scheda elenca chi c'è e aggiunge persone: vedi [Chi è nel canale di un record](/docs/workspace-connections/slack#chi-è-nel-canale-di-un-record).

I canali e le chat restano leggibili: ogni evento viene pubblicato una volta sola, e il primo stato di un record è nella scheda che annuncia il record, non in una scheda a sé. Un'esecuzione di una policy di reperibilità è una sola scheda, modificata man mano che l'esecuzione scala: chi è stato chiamato, quante volte e come, chi no e perché, e chi ha confermato. Una nuova scheda viene pubblicata solo quando qualcuno deve agire: una regola di escalation non ha raggiunto nessuno, o l'esecuzione è finita senza che nessuno confermasse. Che i proprietari del record o gli iscritti alla pagina di stato siano stati informati resta nel suo feed in OneUptime.

La scheda che annuncia un incidente, un avviso, un episodio o un evento di manutenzione dice anche, sopra i suoi pulsanti, chi se ne occupa: chi ne è proprietario e, per un incidente, chi ricopre quale ruolo dell'incidente, gli avvisi collegati e la regola di incidente degli avvisi che lo ha dichiarato. Viene modificata quando uno di questi cambia. Ciò con cui il record nasce è detto lì, e non di nuovo in schede a sé: un incidente dichiarato da un avviso, con una regola del proprietario e un Incident Commander, è una sola scheda nel suo canale o nella sua chat, non una per l'avviso, una per i proprietari e una per il ruolo. Un ruolo, un proprietario o un avviso che arriva dopo viene pubblicato come aggiornamento. Il feed del record in OneUptime conserva una voce per ciascuno.

La scheda che annuncia un record contiene tutta la sua descrizione. Per tenere quelle lunghe fuori da un canale o da una chat, scegli **Prime righe** o **Nessuna descrizione** sotto **Descrizione nei messaggi** nella regola: vedi [Descrizioni nei messaggi](/docs/workspace-connections/slack#descrizioni-nei-messaggi).

**Impostazioni del progetto** > **Area di lavoro** > **Microsoft Teams** elenca i canali che OneUptime vede nei tuoi team, e le chat a cui è stato aggiunto, con **Invia prova** accanto a ciascuno. Una chat compare non appena l'app di OneUptime vi viene aggiunta in Microsoft Teams; **Refresh Chats** recupera le nuove chat e i loro nomi attuali.

Una regola di notifica può appartenere a dei team. **Team responsabili**, sotto **Altri campi**, la riserva ai team che scegli: solo i loro membri e gli Amministratori del progetto possono modificarla o eliminarla, e tutti gli altri che vedono le regole la vedono in sola lettura. Vedi [Regole che appartengono a dei team](/docs/permissions/index#regole-che-appartengono-a-dei-team).

### Messaggi di reperibilità

A ogni cambio turno, i canali e le chat di una policy di reperibilità vengono a sapere chi è reperibile, in una riga:

> 📞 @Ana Lee is now on call for Payments until Sat, Nov 14, 2026 at 5:50 PM, then @Bob Diaz.

Payments rimanda alla policy in OneUptime. Una persona viene nominata con il suo nome Microsoft Teams una volta che ha collegato il proprio account Microsoft Teams a OneUptime, e con il suo nome in OneUptime fino ad allora, in ogni riga di reperibilità. Una persona invitata che non è ancora entrata nel progetto viene nominata con il nome scritto con il suo invito, mai con il suo indirizzo e-mail. Una persona senza nome in OneUptime viene nominata con la parte del suo indirizzo e-mail che precede la @. Gli orari sono mostrati nel fuso orario di ciascun lettore. Il passaggio **Aggiornamenti** di una regola sceglie quali messaggi di reperibilità pubblica, come in Slack, e una nuova regola parte da chi è reperibile ora e quando non lo è nessuno: vedi [Messaggi di reperibilità](/docs/workspace-connections/slack#messaggi-di-reperibilità). Con **Menzionare la persona che entra in reperibilità** attivo, la riga la menziona, e Microsoft Teams la notifica, una volta che ha collegato il proprio account Microsoft Teams.

## Provare una regola

**Testa la regola** nella riga di una regola pubblica un messaggio di prova di quella regola nei canali che indica, così puoi vederlo arrivare. **Notifica di test inviata** dice dove guardare quando il test è partito, e **Test non riuscito** dice perché quando non è partito. Se la regola crea un canale per ogni evento, anche il test ne crea uno vero, nel team della regola, con il prefisso della regola e cinque lettere a caso, ad esempio `prod-abcde`, visibile a tutto il team: la finestra lo dice prima che il test parta. Il canale resta dopo il test; eliminalo in Microsoft Teams quando hai finito.

Come **Invia prova** accanto a un canale in **Impostazioni del progetto** > **Area di lavoro** > **Microsoft Teams**, richiede il permesso di creare regole di notifica: **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore delle impostazioni**, **Membro delle impostazioni**, oppure **Create Workspace Notification Rule** e **Read Workspace Notification Rule** in un ruolo personalizzato. Per chi può solo vedere le regole, come un **Visualizzatore**, **Testa la regola** è bloccato, e il suo suggerimento dice cosa serve; l'API rifiuta la sua prova con "You do not have permission to send test notifications in this project." Su OneUptime Cloud, provare una regola richiede il piano **Growth**, come aggiungerne una.

Su OneUptime Cloud, anche **Invia prova** accanto a un canale o a una chat richiede il piano **Growth**, perché pubblicare in un canale è ciò che fanno regole e riepiloghi. **Invia prova ora** su un riepilogo richiede il permesso di creare riepiloghi (**Create Workspace Notification Summary** e **Read Workspace Notification Summary** in un ruolo personalizzato) e, su OneUptime Cloud, il piano **Growth**; per chiunque altro è bloccato, e il suo suggerimento dice cosa serve. Un client MCP collegato con accesso in sola lettura non può inviare alcuna prova.

## Riepiloghi

La scheda **Riepilogo** di **Incidenti** > **Area di lavoro** > **Microsoft Teams** (e di **Avvisi**) pubblica un riepilogo periodico nei canali che indichi: quanti incidenti o avvisi ci sono stati, quanto in fretta sono stati riconosciuti e risolti, e un elenco con i link. Un incidente, un avviso o un episodio privato conta come gli altri, ma l'elenco ne riporta solo il numero con il link, come in `INC-7 (private incident)`: non tutti nel canale possono aprirlo. Un nuovo riepilogo esce ogni settimana e copre gli ultimi 7 giorni. Lascia vuoto **Invia il primo report alle** e il primo esce alle 09:00 all'inizio della settimana, del giorno o del mese successivo; il modulo dice quando.

Un riepilogo esce secondo l'orologio del suo **Fuso orario**, che parte dal tuo. Lì mantiene la sua ora del giorno tutto l'anno: uno impostato per le 09:00 a Berlino esce ancora alle 09:00 a Berlino dopo il cambio dell'ora legale, e anche le date del suo messaggio sono quelle di Berlino. Tramite l'API, invia `timezone` come nome di fuso orario IANA, come `Europe/Berlin`. Un riepilogo creato senza fuso orario prende quello del profilo di chi l'ha creato, oppure UTC quando lo crea una chiave API.

Il modulo di un riepilogo ha quattro passaggi: **Informazioni di base** (il nome, i canali e il loro **Team**), **Pianificazione**, **Contenuto** (**Cosa includere**) e **Filtri** (quali incidenti o avvisi conta).

**Team** elenca i team della tua connessione Microsoft Teams, e compare quando ce n'è più di uno; con un solo team, il riepilogo viene pubblicato lì. Un riepilogo salvato con un nome di team digitato lo conserva, mostrato come è stato digitato, finché non scegli un team. Quando i team non si possono elencare, il modulo chiede il **Nome del team** come testo, confrontato con il nome del team senza badare a maiuscole e minuscole; un nome condiviso da due team viene rifiutato.

**Invia prova ora** sulla riga di un riepilogo lo pubblica subito. **Riepilogo inviato** dice che ogni canale l'ha ricevuto; **Test non riuscito** dice quanti canali no, ed elenca ciascuno sotto il suo motivo, ad esempio un canale non trovato. I canali che hanno ricevuto il test lo tengono. Il risultato di ogni canale, di un test o di un invio programmato, è una riga nella scheda **Area di lavoro** di **Impostazioni del progetto** > **Notifiche** > **Log di notifica**: **Successo**, o **Errore** con il perché sotto **Motivo**. **Ultimo invio** avanza solo quando almeno un canale ha ricevuto il riepilogo.

## Regole di notifica sotto il piano Growth

Su OneUptime Cloud, le regole di notifica e i riepiloghi sono disponibili dal piano **Growth** in su. Un progetto al di sotto conserva le regole e i riepiloghi che ha già, e questi continuano a pubblicare in Microsoft Teams. Per questo la pagina **Microsoft Teams** di ogni prodotto (Incidenti, Avvisi, Manutenzione programmata, Reperibilità, Monitor) mostra la nota sul piano con questi elencati sotto (**Regole di notifica ancora configurate**, **Riepiloghi ancora configurati**): elimina una regola, oppure disattiva o elimina un riepilogo. Aggiungere o modificare regole e riepiloghi richiede **Growth**.

## Ricevere chiamate in Microsoft Teams

Per essere chiamato con un messaggio diretto quando sei di reperibilità, aggiungi Microsoft Teams ai tuoi metodi di notifica:

:::steps
1. Collega il tuo account Microsoft Teams (vedi [Collegare Microsoft Teams](#collegare-microsoft-teams)).
2. Vai in **Impostazioni utente** > **Metodi di notifica**, apri la scheda **App dell'area di lavoro** e fai clic su **Aggiungi account Microsoft Teams**.
3. Fai clic su **Invia messaggio di prova** nella sua riga. Il messaggio arriva nelle tue chat di Microsoft Teams.
:::

Aggiungerlo lo inserisce subito nelle tue regole di reperibilità, quindi da quel momento le chiamate ti raggiungono in Microsoft Teams. Cambia quali chiamate riceve in **Impostazioni utente** > **Come contattarmi**.

## Salvare i messaggi come note

Reagisci a un messaggio, o a una risposta, nel canale che OneUptime ha creato per un incidente, un avviso, un episodio o un evento di manutenzione, e OneUptime lo salva come nota su quel record. Rileva la reazione entro un minuto e lo conferma con una risposta nel thread:

| Reazione | Salvato come |
| --- | --- |
| 📌 o 📍 | Una nota privata, che può leggere solo chi può vedere il record |
| 📣 o 📢 | Una nota pubblica, mostrata sulla pagina di stato. Solo incidenti ed eventi di manutenzione. Su un incidente privato, una nota privata, e la conferma dice perché. Quando le note pubbliche del progetto richiedono un'approvazione, viene mostrata solo una volta approvata, e la conferma dice chi attende: vedete [Approvazione delle note pubbliche](/docs/incidents/notes-owners-and-feed#approvazione-delle-note-pubbliche). |

La nota riprende il messaggio così come Microsoft Teams lo mostrava: la formattazione, i link e il codice, le persone che menziona con il loro nome, e i file e le immagini come link. Una nota pubblica lascia fuori i file e le immagini, perché si aprono solo per il tuo team.

Sono le parole di chi ha scritto il messaggio: il suo nome in OneUptime se il suo account Microsoft Teams è collegato, altrimenti il nome che mostra Teams. Una nota privata viene collocata nella cronologia al momento in cui il messaggio è stato pubblicato, per quanto tempo dopo venga salvata. Una nota pubblica viene collocata al momento in cui viene salvata, cioè quando la pagina di stato la mostra. La cronologia dice chi l'ha salvata. La nota non viene ripubblicata nel canale, dove il messaggio c'è già.

La nota viene salvata a tuo nome, con i tuoi permessi, e l'app di OneUptime deve essere nel team. Se il tuo account Microsoft Teams non è ancora collegato, OneUptime ti chiede di collegarlo, in una risposta che ti menziona, con un pulsante che salva il messaggio non appena l'hai fatto.

## Parlare con il bot di OneUptime

Scrivi al bot in una chat personale, oppure menziona OneUptime con @ in un canale o in una chat di gruppo: lì risponde solo quando viene menzionato.

| Messaggio | Cosa fa il bot |
| --- | --- |
| `help` | Elenca cosa sa fare. |
| `incident [title or number]` | Apre il modulo dell'incidente, con il titolo compilato. Il numero di un incidente, come `42` o `INC-42`, mostra invece quell'incidente: vedi [Gestire un incidente da Microsoft Teams](#gestire-un-incidente-da-microsoft-teams). |
| `maintenance [title]` | Apre il modulo della manutenzione programmata, con il titolo compilato. |
| `oncall` | Elenca chi è reperibile in questo momento in ogni pianificazione di reperibilità che puoi vedere, fino a quando, e chi è il prossimo. |
| `page [who] [message]` | Chiama le persone che menzioni con @ per il tuo messaggio, oppure invia una scheda per scegliere chi chiamare. Vedi [Chiamare qualcuno da Microsoft Teams](#chiamare-qualcuno-da-microsoft-teams). |
| `ask [question]`, o qualsiasi domanda in linguaggio naturale | OneUptime AI risponde su log, trace, metriche, incidenti e monitor, per esempio "quali monitor sono giù in questo momento?". Le risposte si limitano a leggere: se gli chiedi una modifica, dice come farla qui, per esempio con `incident` o con i pulsanti delle schede di OneUptime, oppure rimanda a Chiedi all'IA per tutto il resto. Nel canale di un incidente o di un avviso, risponde su quell'incidente o quell'avviso. Può leggere anche con i [server MCP esterni](/docs/ai/external-mcp-servers#in-slack-e-microsoft-teams) del tuo progetto, solo con i loro strumenti che leggono. |
| `show active incidents`, `show active alerts` | Elenca ciò che è aperto adesso. |
| `show scheduled maintenance`, `show ongoing maintenance` | Elenca gli eventi di manutenzione in arrivo, o in corso. |

A parte le liste `show`, sono le parole che seguono `/oneuptime` in Slack; anche `create incident` e `create maintenance` funzionano ancora. Fare domande a OneUptime AI richiede il tuo account Microsoft Teams collegato e l'IA attivata per il progetto. Se il tuo non è collegato, il bot ti chiede una volta per thread o chat di collegarlo, con un pulsante **Connect Microsoft Teams account**. Vedi [Chiedi all'IA](/docs/ai/ask-ai).

## La tua home in Microsoft Teams

Scrivi `home` al bot di OneUptime e ti risponde con la tua home: una scheda con cosa succede nel progetto, come puoi vederlo tu.

- **La tua reperibilità.** Le pianificazioni di reperibilità in cui sei reperibile adesso, e fino a quando, oppure il tuo prossimo turno.
- **Cosa è aperto.** Gli incidenti e gli avvisi aperti più recenti che puoi leggere, ciascuno con un link alla sua pagina in OneUptime.
- **I suoi pulsanti.** **Declare incident** e **Page someone** rispondono come `incident` e `page`, **Who's on call** come `oncall`, e **Refresh** rilegge la scheda, al suo posto.

Quando aggiungi l'app OneUptime per te, il bot ti invia subito la tua home. La home e gli elenchi `show` leggono come te, quindi richiedono il tuo account Microsoft Teams collegato: finché non lo è, il bot risponde con un pulsante **Connect Microsoft Teams account**. **Apri OneUptime in Microsoft Teams**, in **Impostazioni utente** > **Area di lavoro** > **Microsoft Teams**, apre l'app in Teams.

In un'organizzazione Microsoft 365 collegata a più di un progetto, la home mostra un progetto alla volta. Se il tuo account Microsoft Teams è collegato in due o più di essi, `home` e il messaggio di benvenuto ne mostrano uno senza chiedere quale: il progetto a cui sei passato per ultimo, finché ne sei ancora membro, altrimenti quello dei tuoi progetti che è stato collegato a Microsoft Teams per primo. Sotto il suo nome, scegli un altro dei tuoi progetti nell'elenco **Switch project** e premi **Switch**, oppure, se ne hai solo un altro, premi il pulsante che lo nomina: la scheda viene ridisegnata per quel progetto, e da allora la tua home si apre su di esso.

Quando l'app viene aggiunta a un team, il bot vi saluta: come fargli una domanda e dove aggiungere una regola di notifica che pubblica nei canali del team.

## Creare incidenti e manutenzioni da Microsoft Teams

Scrivere `incident` o `maintenance` al bot di OneUptime apre un modulo per la persona che l'ha scritto, in una chat personale, in un canale o in una chat di gruppo allo stesso modo. Viene compilato a nome di quella persona: come l'account OneUptime a cui è collegato il suo account Microsoft Teams (vedi [Collegare Microsoft Teams](#collegare-microsoft-teams)), con i permessi di quell'account nel progetto. Chi non ha l'account collegato, o il cui account OneUptime non è più membro del progetto, riceve indicazioni su cosa fare in una risposta che lo menziona, invece del modulo.

- **Chi può usarli.** Le persone che possono dichiarare un incidente o creare un evento di manutenzione in OneUptime: **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore degli incidenti** e **Membro degli incidenti** per un incidente (**Create Incident** in un ruolo personalizzato), e **Amministratore della manutenzione programmata** e **Membro della manutenzione programmata** per un evento (**Create Scheduled Maintenance**). A chiunque altro viene detto, e non riceve alcun modulo.
- **Cosa offre un modulo.** Ogni elenco — gravità, monitor, stati dei monitor, policy di reperibilità ed etichette — contiene ciò che può leggere la persona che l'ha chiesto, come lo stesso elenco in OneUptime, e le note "not shown" della scheda contano solo quelli: con un ruolo limitato ad alcune etichette, i monitor e le policy di reperibilità che portano quelle etichette. Un elenco che non può leggere affatto viene omesso. Le policy di reperibilità archiviate non vengono mai offerte.
- **Di cosa tratta l'incidente.** Nella scheda dell'incidente, **Affected Resources** cerca tra host, dispositivi di rete, cluster, database, risorse cloud e servizi del progetto mentre qualcuno scrive, tra quelli che quella persona può leggere, e collega quelli scelti all'incidente: OneUptime AI indaga e corregge ciò a cui un incidente è collegato (vedi [Su quali incidenti agiscono le correzioni di un cluster](/docs/ai/ai-sre#su-quali-incidenti-agiscono-le-correzioni-di-un-cluster)). La scheda omette il campo quando la persona che l'ha chiesta non può leggerne nessuno, o quando il progetto non ne ha. I monitor vengono collegati solo quando qualcuno li sceglie nell'elenco dei monitor della scheda, come dice quell'elenco: un monitor collegato a un incidente che una persona dichiara sospende i suoi controlli finché l'incidente non è risolto, a meno che non sia impostato per continuare il monitoraggio durante gli incidenti (vedi [Monitoraggio mentre un incidente è aperto](/docs/incidents/declaring-incidents#monitoraggio-mentre-un-incidente-è-aperto)). La conferma del bot nomina l'incidente con il suo numero, rimanda a esso e nomina ciò a cui è collegato. Una risorsa scelta che non può più essere collegata (eliminata, archiviata o che la persona che invia la scheda non può più vedere) viene omessa, e il bot lo dice a quella persona in una risposta che la menziona.
- **Nel canale proprio di un avviso.** Scritto nel canale che OneUptime ha creato per un avviso, finché l'avviso è aperto, `incident` apre una scheda che dice che l'incidente viene dichiarato da quell'avviso, e parte dal titolo dell'avviso e dalle risorse a cui è collegato che la persona che l'ha chiesta può vedere. L'incidente viene collegato all'avviso, come uno dichiarato dalla pagina dell'avviso, i proprietari dell'avviso ne sono anche proprietari, e l'incidente di un avviso privato è anch'esso privato. Quando la persona che invia la scheda non può collegare avvisi a incidenti, l'incidente viene dichiarato senza il collegamento, e il bot le dice perché.
- **Iscritti alla pagina di stato.** La scheda dell'incidente chiede **Notify Status Page Subscribers**, subito dopo i suoi monitor, attivo o no come il tuo progetto fa partire la casella in OneUptime (vedi [Notifiche agli iscritti](/docs/incidents/settings#notifiche-agli-iscritti)), e l'incidente viene dichiarato come viene lasciato l'interruttore. Non viene chiesto per l'incidente di un avviso privato, che nessuna pagina di stato mostra. La conferma del bot dice se gli iscritti alla pagina di stato verranno notificati, nominando le pagine di stato (una che la persona che invia la scheda non può leggere viene contata, mai nominata), o perché no: l'interruttore era disattivato, l'incidente è privato o non ha monitor, nessuna pagina di stato mostra i suoi monitor, o quelle pagine non hanno ancora iscritti. Quando l'interruttore era disattivato, dice anche come avvisarli più tardi.
- **In quale stato parte l'incidente.** Un incidente dichiarato dalla scheda è dichiarato a mano, come uno dichiarato in OneUptime. In un progetto che fa partire riconosciuti gli incidenti dichiarati a mano, parte riconosciuto quando non viene scelta alcuna policy di reperibilità, quindi non avvisa nessuno: la scheda lo dice sotto le sue policy di reperibilità, e la conferma del bot dice che è stato riconosciuto già al momento della dichiarazione. Scegli una policy perché le sue persone vengano avvisate. Vedi [Incidenti dichiarati a mano](/docs/incidents/states-and-severities#incidenti-dichiarati-a-mano).
- **Cosa può indicare un modulo.** In un canale o in una chat di gruppo chiunque vi partecipi può inviare il modulo, e viene inviato a nome di chi lo fa, con i suoi permessi. L'incidente o l'evento viene creato con quei permessi e attribuito a quella persona. Un monitor, una policy di reperibilità, un'etichetta, una gravità o uno stato che non può leggere, o uno di un altro progetto, viene rifiutato come uno che il progetto non ha, e non viene creato nulla: il bot risponde "One of the values you picked ... is not available in this project any more. Please pick it again."

**Execute On-Call Policy** su un incidente, un avviso o un episodio funziona allo stesso modo: richiede il permesso di eseguire una policy di reperibilità (**Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore della reperibilità** e **Membro della reperibilità**, oppure **Execute On-Call Policies** in un ruolo personalizzato) e di leggere quell'incidente, avviso o episodio, e offre le policy di reperibilità attive che la persona può leggere, per sceglierne una o più. Ogni policy scelta avvisa le sue persone finché una di loro non risponde o l'incidente, l'avviso o l'episodio non viene risolto, anche se qualcuno l'ha già riconosciuto, e la scheda lo dice sotto il suo elenco. Se una non può partire, le altre partono comunque, e la risposta la nomina, con il motivo. Anche visualizzare un monitor o una policy di reperibilità da una scheda lo legge a nome della persona che ha premuto il pulsante.

## Chiamare qualcuno da Microsoft Teams

In un canale o in una chat di gruppo, `@OneUptime page @Nawaz Dhandala The checkout API is throwing 500s` chiama subito Nawaz. Riceve una telefonata, un SMS, una notifica push o un'email, come dice il suo «Come contattarmi», e ognuna gli dice chi lo ha chiamato, tramite quale team o pianificazione, e il tuo messaggio. Il punto in cui invii il comando decide di cosa tratta la chiamata:

- **Nel canale proprio di un incidente o di un avviso**, quello che OneUptime ha creato per esso, la chiamata riguarda quell'incidente o quell'avviso, e non viene creato nulla di nuovo. Lì il messaggio è facoltativo: basta `@OneUptime page @Nawaz Dhandala`. Le persone che chiami vengono chiamate finché una di loro non risponde, dalla chiamata o confermando l'incidente o l'avviso; se lo conferma qualcun altro la chiamata non si ferma, mentre risolverlo la ferma.
- **Ovunque altrove**, come in un altro canale, in una chat di gruppo, in una chat personale con il bot o nel canale di un incidente o di un avviso già risolto, OneUptime crea un avviso il cui titolo è il tuo messaggio, e chiama finché qualcuno non conferma l'avviso. Lo dice la scheda, e la chiamata mostrata nella conversazione nomina l'avviso.
- **Chi viene chiamato subito.** Le persone che menzioni con @, e chi è reperibile nelle pianificazioni seguite da un tag che menzioni con @ (vedi [Tag di reperibilità](#tag-di-reperibilità)), quando le segue un messaggio, oppure senza messaggio nel canale proprio di un incidente o di un avviso. OneUptime riconosce una persona dall'account OneUptime a cui è collegato il suo account Microsoft Teams, oppure dal suo indirizzo email in Microsoft Teams. Nessuno al di fuori del progetto viene chiamato.
- **Tutto il resto riceve una scheda.** Senza nessuno menzionato con @, come in una chat personale con il bot, senza messaggio dove la chiamata ne richiede uno, con un tag che non segue nessuna pianificazione di reperibilità che puoi vedere, o con una persona che OneUptime non riesce a riconoscere, il bot risponde con la scheda **Page someone**, con quello che hai scritto già compilato, e dice chi non è riuscito a scegliere. Nel canale proprio di un incidente o di un avviso, la scheda si apre con quell'incidente o quell'avviso. Scegli persone, un team, una pianificazione di reperibilità, che chiama chi è reperibile in essa in quel momento, o una policy di reperibilità, che chiama tramite le sue regole di escalation, e inviala. Chiunque nella conversazione può inviare la scheda, a proprio nome. Una volta che ha chiamato, la scheda viene rimossa, così nessuno chiama due volte con essa.
- **Dove si vede.** La conversazione mostra la chiamata come una sola scheda, tenuta aggiornata: chi è stato chiamato e come, ogni team con il suo nome seguito dalle sue persone, il tuo messaggio, e chi ha confermato. Dove il bot non può pubblicarla, la sua risposta dice chi è stato chiamato, con un link all'incidente o all'avviso.
- **Chi può chiamare.** Nel canale proprio di un incidente o di un avviso, chiunque possa eseguire una policy di reperibilità (**Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore della reperibilità** e **Membro della reperibilità**, oppure **Execute On-Call Policies** in un ruolo personalizzato) e leggere quell'incidente o quell'avviso. Ovunque altrove la chiamata crea un avviso, quindi richiede anche il permesso di crearne uno: **Proprietario del progetto**, **Amministratore del progetto** e **Membro del progetto**, oppure **Membro della reperibilità** insieme ad **Membro degli avvisi** (**Execute On-Call Policies** e **Create Alert** in un ruolo personalizzato). Chiamare direttamente persone, un team o una pianificazione, senza una policy di reperibilità dietro la chiamata, richiede anche l'accesso a tutte le policy di reperibilità del progetto. A chiunque altro viene detto in una risposta, e nessuno viene chiamato. Su OneUptime Cloud, chiamare richiede il piano Growth: al di sotto, OneUptime indica il piano necessario, e nessuno viene chiamato.

Per tenere informate alcune persone mentre altre rispondono, chiamale come osservatori. Nel canale proprio di un incidente o di un avviso, scrivi `as observers` dopo chi chiamare, come in `@OneUptime page @Oversight as observers Team Y is on it`, oppure scegli **Observers: keep them informed** sotto **Page them as** nella scheda. La loro chiamata dice che sono osservatori, e confermarla dice solo che l'hanno vista: l'incidente o l'avviso non viene confermato, la chiamata di nessun altro si ferma, e dove la chiamata è mostrata, dice che sono chiamati come osservatori. Una chiamata per qualcosa di nuovo ha bisogno di qualcuno che risponda, quindi altrove `as observers` viene rifiutato e nessuno viene chiamato.

## Tag di reperibilità

Mantieni un tag di Microsoft Teams, come `@Payments on-call`, uguale a chi è reperibile in una o più pianificazioni di reperibilità, così chiunque nel suo team può menzionarlo con @ per raggiungerli. OneUptime cambia i membri del tag a ogni passaggio di consegne e sostituzione, e lo controlla ogni 15 minuti.

:::steps
### Collegare un tag a una pianificazione

Apri la pianificazione in **Reperibilità** > **Pianificazioni di reperibilità**. Nella sua scheda **Tag di Microsoft Teams**, fai clic su **Collega tag**, scegli il team e dai un nome al tag: il tag del team con quel nome, oppure uno nuovo creato da OneUptime. I suoi membri vengono sostituiti subito da chi è reperibile.

### Collegarlo anche alla pianificazione secondaria

Per un tag che contenga la reperibilità primaria e quella secondaria, collega lo stesso tag anche nella pagina della pianificazione secondaria. Un tag può seguire qualsiasi numero di pianificazioni.
:::

- **Cosa mostra la scheda.** Chi c'è ora in ogni tag, il suo team, le altre pianificazioni che segue e se è **Aggiornato**. Un tag contiene solo membri del suo team: chi è reperibile ma non è nel team viene indicato, con il motivo.
- **Nessuno reperibile.** OneUptime toglie tutti dal tag finché qualcuno non è reperibile. Un nuovo tag ha bisogno di qualcuno del team reperibile, perché Microsoft Teams non crea tag vuoti.
- **Chiamarlo.** `@OneUptime page @Payments on-call The checkout API is down` chiama chi è reperibile nelle pianificazioni seguite dal tag. Vedi [Chiamare qualcuno da Microsoft Teams](#chiamare-qualcuno-da-microsoft-teams).
- **Cosa serve a Microsoft 365.** Modificare i tag richiede l'autorizzazione `TeamworkTag.ReadWrite.All` dell'app, che un amministratore di Microsoft 365 concede con **Concedi consenso amministratore** in **Impostazioni del progetto** > **Area di lavoro** > **Microsoft Teams**. Se la tua organizzazione ha dato il consenso prima che OneUptime potesse mantenere i tag, dallo di nuovo una volta.
- **Chi può collegarne uno.** I ruoli che possono modificare le pianificazioni: **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore della reperibilità** e **Membro della reperibilità**, oppure **Edit On-Call Schedule** in un ruolo personalizzato. Su OneUptime Cloud, collegarne uno richiede il piano **Growth**.
- **Scollegare.** OneUptime smette di modificare il tag. Il tag e i suoi membri restano in Microsoft Teams come sono.

## Gestire un incidente da Microsoft Teams

La scheda di un incidente ha quattro pulsanti, **Acknowledge Incident**, **Resolve Incident**, **Add Note** e **View Incident**, e il resto nel suo menu, il pulsante con tre puntini:

| Voce del menu | Cosa fa |
| --- | --- |
| **Change Severity** | Imposta la gravità dell'incidente. |
| **Change Incident State** | Porta l'incidente a uno stato successivo. |
| **Assign Role** | Dà a qualcuno un ruolo nell'incidente, come **Incident Commander**. Un ruolo per una sola persona passa a lei. |
| **Page Someone** | Chiama persone, un team, chi è reperibile in una pianificazione, o una policy di reperibilità per l'incidente, con un messaggio facoltativo. Tutte le persone che chiama, anche quelle di una policy, vengono chiamate finché una di loro non risponde o l'incidente non viene risolto. |
| **Edit Custom Fields** | Imposta i campi personalizzati dell'incidente, ognuno compilato con ciò che l'incidente contiene. Un campo lasciato vuoto viene svuotato. |

`incident 42`, scritto al bot, risponde con l'incidente 42, questi pulsanti e il suo menu. Scrivi il numero come lo mostra OneUptime: `42`, `#42` o `INC-42`. Nel canale proprio di un incidente, `incident` da solo mostra quell'incidente.

- **Chi può usarli.** Le persone che possono fare la stessa modifica in OneUptime, come in Slack: vedi [Gestire un incidente da Slack](/docs/workspace-connections/slack#gestire-un-incidente-da-slack). Ogni voce risponde con una scheda, compilata come la persona che l'ha premuta può vedere l'incidente. Chiunque nella conversazione può inviare la scheda, a proprio nome, con i propri permessi.
- **Cosa succede.** La modifica viene fatta a nome della persona che ha inviato la scheda, come in OneUptime, e il feed dell'incidente dice cosa è cambiato. Il bot lo dice in una risposta che la menziona, e rimuove la scheda, così nessuno la invia due volte. **Page Someone** dice chi è stato chiamato, o perché nessuno; un incidente già risolto non chiama nessuno.
- **Dove Microsoft Teams è diverso.** Una scheda non può dire sotto un campo cosa c'è di sbagliato: un valore che non va bene viene indicato in una risposta, e la scheda resta per essere corretta e inviata di nuovo. Un campo di data e ora è un giorno e un'ora, nel tuo fuso orario. Un client Teams meno recente mostra il menu come altri pulsanti. `incident 42` risponde nella conversazione, dove tutti quelli che ne fanno parte possono vedere l'incidente.
- **Schede pubblicate prima del menu.** Mantengono il loro pulsante **Execute On-Call Policy**, che continua a funzionare: **Page Someone** chiama anche una policy di reperibilità. Avvisi ed episodi mantengono il loro.

## Agire su incidenti, avvisi ed eventi da Microsoft Teams

I pulsanti delle schede di OneUptime agiscono a nome della persona che li preme, in una chat personale, in un canale o in una chat di gruppo allo stesso modo: come l'account OneUptime a cui è collegato il suo account Microsoft Teams, con i permessi di quell'account nel progetto. **Acknowledge**, **Resolve**, **Change State**, **Add Note** ed **Execute On-Call Policy** su un incidente, un avviso o un episodio, e **Mark as Ongoing**, **Mark as Complete**, **Change State** e **Add Note** su un evento di manutenzione, fanno ciascuno la modifica che la stessa azione fa in OneUptime, e lì viene attribuita a quella persona: la cronologia degli stati e il feed del record mostrano chi ha cambiato il suo stato, e la nota è sua. Una nota salvata da un messaggio con una reazione viene pubblicata allo stesso modo.

- **Chi può usarli.** Le persone che possono fare la stessa modifica in OneUptime. Riconoscere, risolvere o cambiare lo stato di un incidente richiede il permesso di cambiarne lo stato: **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore degli incidenti** e **Membro degli incidenti**, oppure **Create Incident State Timeline** in un ruolo personalizzato. Un avviso, un episodio o un evento di manutenzione richiede lo stesso permesso per il proprio tipo (**Create Alert State Timeline**, per esempio), e una nota richiede il permesso di pubblicare quel tipo di nota. Come il pannello dello stato in OneUptime, non chiedono il permesso di modificare l'incidente o l'avviso in sé. A chiunque altro viene detto, e non cambia nulla.
- **Quali record.** Quelli che la persona può leggere, come in OneUptime: con un ruolo limitato ad alcune etichette, gli incidenti, gli avvisi, gli episodi e gli eventi che le portano. Un pulsante su qualsiasi altro record dice perché, e non cambia nulla: su un incidente che il suo ruolo non raggiunge, "your access in this project does not include this incident. Ask a Project Admin for access to it."; su un incidente privato di cui non è proprietaria, "this incident is private, so only its owners, Project Owners and Project Admins can see it. Ask one of them to add you as an owner."; e su uno eliminato nel frattempo, "the incident was not found. It may have been deleted." Su OneUptime Cloud, una modifica che il piano del progetto non include viene rifiutata indicando il piano che richiede.
- **Cosa offre Change State.** Gli stati che la persona può leggere e in cui il record può passare dopo, nell'ordine del progetto: nessuno precedente allo stato in cui si trova, per un episodio come per un incidente, un avviso o un evento di manutenzione, poiché un cambio di stato non fa mai risalire un record nel suo elenco (vedi [L'ordine è un vincolo reale](/docs/incidents/states-and-severities#lordine-è-un-vincolo-reale-non-una-preferenza-di-visualizzazione)). Uno stato [riservato ad alcune etichette](/docs/incidents/states-and-severities#limitare-uno-stato-ad-alcuni-incidenti) viene omesso quando il record non ne ha nessuna. Se non può leggerne nessuno, il bot dice "No incident states are available to you in this project. Ask a Project Admin for access to them."; quando il record è nell'ultimo stato che può raggiungere, dice "There is no later state to move this incident to." Nessuno dei due mostra una scheda vuota.
- **Add Note su un incidente privato.** Un incidente privato non accetta note pubbliche, quindi la sua scheda non chiede il tipo di nota e aggiunge una nota privata. Anche una scheda inviata prima che diventasse privato aggiunge una nota privata, e lo dice. Vedi [Gli incidenti privati accettano solo note private](/docs/incidents/notes-owners-and-feed#gli-incidenti-privati-accettano-solo-note-private).
- **Dove riceve la risposta.** In una risposta nella stessa conversazione, il thread della scheda in un canale, che menziona la persona, così Microsoft Teams la avvisa. Un pulsante premuto troppo tardi dice chi è arrivato prima, e quando, per esempio "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **Se il suo account non è collegato.** La risposta le chiede di collegarlo, con un pulsante **Connect Microsoft Teams account**. Il pulsante apre le sue impostazioni Microsoft Teams in OneUptime e collega il suo account in un solo passaggio, dopo l'accesso a OneUptime se serve. Poi OneUptime completa ciò che ha premuto, a suo nome, e risponde nella stessa conversazione; per un pulsante che apre un modulo, o un comando, le chiede di premerlo o di digitarlo di nuovo. Il pulsante funziona una volta, per 30 minuti, e solo per l'account Microsoft che lo ha premuto.

## Approvare una correzione proposta da OneUptime AI

Una correzione che OneUptime AI propone per l'approvazione viene pubblicata nei canali dell'incidente o dell'avviso come scheda, con le sue modifiche e tre pulsanti. **Review and approve** risponde con una scheda con tutto ciò che la correzione esegue e **Approve and run**, che esegue esattamente quello, a nome della persona che lo preme; una volta approvata, quella scheda viene rimossa e la persona viene informata che la correzione è in corso. **Dismiss** rifiuta la correzione, e **View in OneUptime** apre l'incidente o l'avviso. Agiscono a nome della persona che li preme, come ogni pulsante delle schede di OneUptime: l'approvazione richiede il permesso di approvare correzioni nel progetto e, per una correzione su un cluster o una risorsa, di modificarli. Una correzione che è cambiata dopo la pubblicazione della sua scheda viene rifiutata, e non viene eseguito nulla. Vedi [Approvare o rifiutare una correzione da Slack o Microsoft Teams](/docs/ai/ai-sre#approvare-o-rifiutare-una-correzione-da-slack-o-microsoft-teams).

## Approvare una nota pubblica

Quando le note pubbliche del progetto richiedono approvazione e attivi Microsoft Teams per **Approvazione delle note pubbliche** nelle impostazioni delle notifiche, ogni nota pubblica che attende un passaggio che approvi arriva come scheda nella tua chat personale con il bot di OneUptime: chi l'ha inviata, il passaggio che attende, la nota e tre pulsanti. **Approve** la approva per quel passaggio; all'ultimo passaggio si chiama **Approve and publish** e la nota viene pubblicata subito. **Reject** risponde con una scheda che chiede **Why are you rejecting it?**: il motivo è obbligatorio e l'autore della nota lo vede; una volta rifiutata la nota, la scheda viene rimossa. **View in OneUptime** apre la nota. I pulsanti agiscono come te, con le stesse regole di OneUptime: devi essere indicato nel passaggio, direttamente o tramite un team, e non puoi decidere su una nota che hai inviato né approvare due passaggi della stessa nota. Il bot risponde nella stessa chat. Un clic dopo che qualcun altro ha deciso, o dopo che la nota o i suoi passaggi sono cambiati, non decide nulla e dice che cosa è successo. Una volta decisa la nota, la scheda di ogni approvatore che la riguarda, compresa la tua, cambia per dire che cosa è successo: approvata per il suo passaggio e chi attende ora, pubblicata, rifiutata, modificata o inviata di nuovo per l'approvazione, pubblicata senza approvazione, o eliminata. Mantiene **View in OneUptime**, e **Approve** e **Reject** spariscono. Se il tuo account Microsoft Teams non è collegato, la risposta ti chiede di collegarlo e OneUptime approva la nota per te appena lo hai fatto; per **Reject**, premilo di nuovo. Quando i passaggi di approvazione cambiano mentre una nota attende, anche il vostro messaggio che la riguarda cambia se la nota non attende più il vostro passaggio o non venite più interpellati, e le persone che attende ora ricevono un messaggio proprio. Vedi [Approvazione delle note pubbliche](/docs/incidents/notes-owners-and-feed#approvazione-delle-note-pubbliche).

## Scollegare

- **Disconnetti** scollega solo il tuo account Microsoft Teams, e rimuove con esso il tuo metodo di notifica Microsoft Teams.
- **Uninstall OneUptime from Microsoft Teams**, in **Impostazioni del progetto** > **Area di lavoro** > **Microsoft Teams**, scollega il progetto. OneUptime smette di pubblicare in Microsoft Teams, e i menu **Area di lavoro** smettono di elencarlo. Le regole di notifica e i riepiloghi vengono conservati per quando lo ricolleghi.

> [!WARNING]
> Disinstallare scollega anche l'account Microsoft Teams di ogni membro del progetto, e rimuove i metodi di notifica Microsoft Teams e i passaggi di «Come contattarmi» che li usavano. Un progetto è collegato a una sola organizzazione Microsoft 365: per spostarlo in un'altra, scegli invece **Connect a Different Organization** nello stesso menu. Disinstalla OneUptime allo stesso modo, poi chiede il consenso a un amministratore Microsoft 365 dell'altra organizzazione.

## Risoluzione dei problemi

:::details Una prova dice che l'app di OneUptime non è installata nel team
Microsoft ha rifiutato la pubblicazione perché il bot non è in quel team. Aggiungi l'app al team (vedi [Collegare Microsoft Teams](#collegare-microsoft-teams)) oppure, per un canale privato, al canale stesso. Aggiungerla a un team non vale per gli altri.
:::

:::details La scheda Microsoft Teams o una regola dice Non funziona
La scheda Microsoft Teams del progetto dice **Non funziona**, da quando e cosa ha risposto Microsoft Teams, quando rifiuta ogni messaggio che OneUptime pubblica per il progetto: un amministratore di Teams ha bloccato l'app (`403 BotDisabledByAdmin`), oppure il collegamento ha perso il suo accesso (`403`, o un `401` da Microsoft Graph). OneUptime se ne accorge al primo messaggio che Microsoft rifiuta. I Proprietari del progetto e gli Amministratori del progetto ricevono un'email ogni volta che succede, e **Stato della configurazione** lo elenca. Se l'app è stata bloccata, sbloccala nell'interfaccia di amministrazione di Teams, poi premi **Collega di nuovo** sulla scheda, che chiede di nuovo il consenso a un amministratore di Microsoft 365: le regole di notifica vengono conservate. Quando il Bot Framework rifiuta il bot del server stesso (`401`, `BotNotRegistered`), i messaggi di tutti i progetti falliscono e collegarsi di nuovo non serve: la scheda resta com'è, e Integrità di OneUptime nell'Admin Dashboard dice cosa devono correggere gli amministratori del server.

Una regola il cui team o canale rifiuta i suoi messaggi, perché l'app non è nel team o il canale è stato eliminato, dice **Non funziona** sulla sua scheda e in **Regole di notifica**, con cosa ha risposto Microsoft. Aggiungi l'app al team, oppure scegli un altro canale nella regola. Il prossimo messaggio pubblicato lì lo cancella, e lo stesso fa la modifica della regola. Se Microsoft è occupato (`429`, `503`), non viene segnato nulla.
:::

:::details Microsoft Teams non è stato collegato
Quando Microsoft ti riporta indietro senza un collegamento, la pagina da cui sei partito dice **Microsoft Teams non è stato connesso**, e una frase dice perché: ti manca il permesso, il link è stato già usato o è scaduto, hai effettuato l'accesso a un'altra organizzazione Microsoft 365, oppure la tua organizzazione non ha ancora team. Vedi [La connessione non è stata completata](/docs/self-hosted/microsoft-teams-integration#la-connessione-non-è-stata-completata) per ogni frase e cosa fare.
:::

:::details Il bot dice che il mio account non è collegato
Premi **Connect Microsoft Teams account** nella risposta del bot per collegarlo in un solo passaggio, oppure collegalo in **Impostazioni utente** > **Area di lavoro** > **Microsoft Teams** con **Connect my account with Microsoft Teams**. In entrambi i casi accedi all'organizzazione a cui è collegato il progetto, come ospite se lì sei un ospite. Se sei un ospite e in passato hai collegato l'account della tua organizzazione, collegalo di nuovo.
:::

:::details Microsoft dice che l'account selezionato non esiste nel tenant
Ogni accesso Microsoft di un progetto va all'organizzazione Microsoft 365 a cui è collegato, che la scheda **Admin Consent Completed** nomina. Microsoft ferma sulla propria pagina un account che non è in quell'organizzazione (`AADSTS50020`) e non ti rimanda indietro. Accedi con il tuo account di quell'organizzazione. Per collegare invece il progetto alla tua organizzazione, scegli **Connect a Different Organization** nel menu di quella scheda e fai concedere il consenso a un amministratore Microsoft 365 della tua organizzazione.
:::

:::details Tutte le notifiche falliscono su un server self-hosted
L'app di Teams installata nei tuoi team deve essere il pacchetto creato dal tuo server, e Microsoft deve poter raggiungere l'endpoint del bot del tuo server. Vedi la risoluzione dei problemi di [Integrazione Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#risoluzione-dei-problemi).
:::

## Passaggi successivi

:::cards
- [Slack](/docs/workspace-connections/slack): Le stesse notifiche e azioni in Slack.
- [Videochiamate](/docs/workspace-connections/video-calls): Dai a ogni incidente una chiamata, pubblicata con i suoi aggiornamenti.
- [Integrazione Microsoft Teams](/docs/self-hosted/microsoft-teams-integration): Configurare il bot di Teams su un server self-hosted.
- [Dichiarare un incidente](/docs/incidents/declaring-incidents): Tutti i modi in cui inizia un incidente, e cosa viene eseguito allora.
:::
