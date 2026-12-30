# Slack

Collega OneUptime a Slack per pubblicare nei tuoi canali incidenti, avvisi, episodi, manutenzioni programmate, monitor e aggiornamenti di reperibilità, dare a ogni incidente un canale tutto suo e lasciare che i responder agiscano senza uscire da Slack: riconoscere, risolvere, aggiungere note, chiamare la reperibilità e dichiarare incidenti.

:::cards
- [Collegare Slack](#collegare-slack): Installa OneUptime nel tuo workspace, poi collega il tuo account.
- [Chiedere a tutti di collegare il proprio account](#chiedere-a-tutti-di-collegare-il-proprio-account): Scrivi in un colpo solo a tutti i membri che non hanno ancora collegato il proprio account.
- [Regole di notifica](#regole-di-notifica): Decidi quali eventi vengono pubblicati dove, e quali hanno un canale tutto loro.
- [Chi è nel canale di un record](#chi-è-nel-canale-di-un-record): Vedi chi c'è, entra e aggiungi persone, dalla pagina del record.
- [Il comando /oneuptime](#il-comando-oneuptime): Dichiara incidenti, programma manutenzioni, vedi chi è reperibile e chiedi all'IA.
- [Gruppi di utenti di reperibilità](#gruppi-di-utenti-di-reperibilità): Mantieni un gruppo di utenti uguale a chi è reperibile, e chiamalo.
- [Agire su incidenti, avvisi ed eventi da Slack](#agire-su-incidenti-avvisi-ed-eventi-da-slack): I pulsanti dei messaggi di OneUptime.
:::

## Come funziona

```mermaid title="Da un evento in OneUptime a un messaggio in Slack"
flowchart TB
    event["Un incidente, un avviso o un evento<br/>viene creato o cambia"] --> rules{"Regole di notifica<br/>le cui condizioni corrispondono"}
    rules -->|"Un canale<br/>per ciascuno"| own["Un canale tutto suo,<br/>con le sue persone invitate man mano"]
    rules -->|"Pubblica in canali esistenti"| existing["I tuoi canali esistenti"]
    own --> message["Un messaggio con pulsanti"]
    existing --> message
    message -->|"Un responder ne preme uno"| change["La modifica avviene in OneUptime,<br/>a nome di quel responder"]
```

Due collegamenti rendono tutto possibile:

- **Il collegamento del progetto**, fatto una volta: l'app di OneUptime installata nel tuo workspace Slack. Pubblica i messaggi, crea i canali e invita le persone.
- **Il collegamento di ogni persona**: il suo account Slack collegato al suo account OneUptime. Pulsanti, comandi e reazioni con emoji agiscono a nome di quella persona, con i suoi permessi nel progetto.

Un workspace Slack può essere collegato a più di un progetto, per esempio produzione e staging. Un pulsante o un modulo agisce nel progetto del record a cui si riferisce. Un comando o un messaggio a OneUptime agisce nel progetto del canale in cui è scritto, per esempio il canale di un incidente, altrimenti nell'unico progetto in cui è collegato il tuo account Slack. Quando niente lo indica, OneUptime ti chiede quale progetto intendi, con un pulsante per ogni progetto di cui fai parte, e prosegue lì appena scegli. In una conversazione con OneUptime AI, la tua scelta vale per il resto del thread.

## Prima di iniziare

- **Un ruolo che può collegare il progetto:** **Proprietario del progetto**, **Amministratore del progetto** o **Membro del progetto**. Disinstallare l'app richiede **Proprietario del progetto** o **Amministratore del progetto**.
- **Un workspace Slack** in cui puoi installare app.
- **Il piano Growth su OneUptime Cloud** per le regole di notifica e i riepiloghi. Vedi [Regole di notifica sotto il piano Growth](#regole-di-notifica-sotto-il-piano-growth).
- **Su un server self-hosted,** prima un'app Slack configurata per esso. Vedi [Integrazione Slack](/docs/self-hosted/slack-integration).

## Collegare Slack

:::steps
### Installare OneUptime nel tuo workspace Slack

Vai in **Impostazioni del progetto** > **Area di lavoro** > **Slack** e fai clic su **Connetti con Slack**. Scegli il workspace e autorizza OneUptime. Slack ti riporta alla stessa pagina, che ora indica il workspace a cui è collegato il progetto. Finché nessun workspace è collegato, la sezione **Area di lavoro** dei menu Incidenti, Avvisi, Manutenzione programmata, Monitor e Reperibilità contiene **Collega un'area di lavoro**, che porta anch'esso qui.

### Collegare il tuo account Slack

Installare l'app collega l'account di chi l'ha installata. Tutti gli altri collegano il proprio account Slack in **Impostazioni utente** > **Area di lavoro** > **Slack** con **Connect my account with Slack**, per agire sugli incidenti e ricevere messaggi diretti a proprio nome. Quella sezione compare non appena il progetto è collegato a Slack. Per coinvolgere un intero team in una volta sola, vedi [Chiedere a tutti di collegare il proprio account](#chiedere-a-tutti-di-collegare-il-proprio-account).

### Aggiungere una regola di notifica

Vai in **Incidenti** > **Area di lavoro** > **Slack**. La sezione **Area di lavoro** elenca solo gli spazi di chat che il tuo progetto ha collegato, quindi **Slack** vi compare non appena è collegato. Crea una regola, per esempio una che crea un canale Slack per ogni nuovo incidente con tutti quelli che ci lavorano: le persone allertate, il comandante dell'incidente e i proprietari. Vedi [Regole di notifica](#regole-di-notifica).

### Provare la regola

Fai clic su **Testa la regola** nella riga della regola. Un messaggio di prova arriva nei canali indicati dalla regola. Vedi [Provare una regola](#provare-una-regola).
:::

## Organizzazioni Slack Enterprise

Con Slack Enterprise Grid, un progetto può funzionare in più workspace della tua organizzazione. Installa OneUptime per l'intera organizzazione invece che per un solo workspace:

1. Un amministratore o proprietario dell'organizzazione fa clic su **Connetti con Slack** in **Impostazioni del progetto** > **Area di lavoro** > **Slack**, sceglie l'organizzazione invece di uno dei suoi workspace nella pagina di installazione di Slack e autorizza OneUptime.
2. Nelle impostazioni dell'organizzazione di Slack, un amministratore aggiunge OneUptime a ogni workspace che deve usarlo.
3. La scheda **Spazi di lavoro Slack** elenca questi workspace. Fai clic su **Aggiorna** dopo aver aggiunto OneUptime a un altro workspace.

- **Quale workspace usa una regola.** Le regole di notifica scelgono lo **Spazio di lavoro Slack** dei loro canali. Se resta vuoto, la regola usa il workspace predefinito e cerca lì per primi i canali che nomina. **Imposta come predefinito** sulla scheda cambia il predefinito. Se OneUptime viene rimosso dal workspace predefinito, il primo in ordine alfabetico dei workspace rimasti diventa il predefinito. Resta il predefinito quando OneUptime viene aggiunto di nuovo al vecchio workspace.
- **Un workspace da cui OneUptime è stato rimosso.** Una regola che lo sceglie non pubblica al suo posto in un altro workspace: la scheda della regola, **Testa la regola** e i log di notifica dicono che OneUptime non vi è più aggiunto. Anche la scheda **Canale Slack** lo dice quando il canale si trova in quel workspace. Aggiungi di nuovo OneUptime a quel workspace nelle impostazioni dell'organizzazione di Slack, oppure scegli un altro workspace nella regola.
- **Dove funziona OneUptime.** Pulsanti, comandi, la scheda Home e OneUptime AI funzionano in ognuno di questi workspace, e i membri collegano il proprio account Slack da uno qualsiasi di essi.
- **Un progetto collegato a un solo workspace.** Se quel workspace fa parte dell'organizzazione, il progetto mantiene regole, canali e account collegati quando viene installato per l'intera organizzazione con **Installa per l'organizzazione** nella stessa pagina. Quel workspace diventa il predefinito.
- **Su un server self-hosted,** un'app Slack creata dal manifest di OneUptime lo consente già: il manifest imposta `org_deploy_enabled`.

## Chiedere a tutti di collegare il proprio account

Nessuno può collegare l'account Slack di un'altra persona, nemmeno un amministratore: ognuno accede al proprio. Per coinvolgere un intero team, un **Proprietario del progetto** o un **Amministratore del progetto** chiede a tutti in una volta di collegare il proprio account, in **Impostazioni del progetto** > **Area di lavoro** > **Slack**. La scheda **Members' Slack accounts** indica quanti membri hanno collegato il proprio account. **Ask everyone to connect** invia a ogni membro che non l'ha ancora fatto un messaggio diretto di OneUptime in Slack, con un pulsante **Connect Slack account** che collega il suo account con un clic.

- **Chi riceve un messaggio.** Ogni membro del progetto che non ha collegato il proprio account Slack, trovato in Slack tramite il suo indirizzo email. Chi ha ricevuto la richiesta nelle ultime 24 ore non la riceve di nuovo, quindi chiedere ancora il giorno dopo la ricorda solo a chi non ha ancora collegato il proprio account.
- **Cosa dice la scheda.** A che punto sono i messaggi mentre vengono inviati, poi chi ha fatto la richiesta e quanti membri hanno ricevuto un messaggio. I membri che OneUptime non ha trovato in Slack tramite il loro indirizzo email sono indicati per nome nella scheda: collegano il proprio account da soli in **Impostazioni utente** > **Area di lavoro** > **Slack**.
- **Cosa collega il pulsante.** L'account Slack di chi lo preme ed effettua l'accesso, al proprio account OneUptime. Un messaggio inoltrato a qualcun altro non collega nulla al membro a cui era stato inviato.

## Regole di notifica

Una regola di notifica dice quali eventi vengono pubblicati in Slack, e dove. Ogni prodotto ha le sue regole, in **Area di lavoro** > **Slack** nel suo menu:

| Prodotto | Schede della sua pagina **Slack** |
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
| **Destinazione** | Dove pubblica: **Pubblica in canali esistenti** con i nomi dei canali, **Crea un canale per ogni incidente** (o avviso, episodio, evento, monitor o policy di reperibilità) con chi ci entra, o entrambi. Sotto il passaggio, **Cosa fa questa regola** lo dice a frasi, come la scheda della regola. |
| **Aggiornamenti** | Solo incidenti, avvisi, episodi, eventi di manutenzione, policy di reperibilità e casi di sicurezza: quali aggiornamenti la regola pubblica dopo il primo messaggio del record. **Ogni aggiornamento** li pubblica tutti, e una nuova regola parte da questa scelta, tranne quella di una policy di reperibilità. **Solo aggiornamenti chiave** pubblica quelli che contano di più, che il passaggio elenca per ogni tipo di record: per un incidente, la sua risoluzione o riapertura, i cambiamenti di gravità, le note pubbliche e il post-mortem; per una policy di reperibilità, chi è reperibile ora e quando non lo è nessuno, da cui parte una nuova regola di policy di reperibilità; per un caso di sicurezza, i nuovi casi e gli aumenti di priorità, le approvazioni richieste, gli obiettivi di risposta e i casi che OneUptime AI affida alle persone. **Scegli gli aggiornamenti** ti permette di spuntarli uno per uno, tra cui le modifiche ai campi personalizzati di un incidente o di un avviso e i promemoria che un record è ancora aperto. Qualunque cosa scegli, la regola pubblica il primo messaggio del record, e una videochiamata quando ne inizia una. Un caso di sicurezza non ha un primo messaggio: la sua regola pubblica solo le notifiche che sceglie. Vedi [Messaggi di reperibilità](#messaggi-di-reperibilità). |
| **Video Call** | Solo incidenti e avvisi: avvia una chiamata per ciascuno. Vedi [Videochiamate](/docs/workspace-connections/video-calls). |

Ogni condizione si legge come una frase: il campo, come si confronta e il valore. I valori da scegliere vengono dagli elenchi del progetto, come i suoi stati, le gravità, le etichette e i monitor. Una regola di reperibilità sceglie le sue policy in **Policy di reperibilità**, che continua a corrispondere a una policy anche dopo che è stata rinominata, mentre **Nome della policy di reperibilità** cerca parole nel nome di una policy. Ogni tipo di evento che ha proprietari ha una condizione sul proprietario, come **Proprietario dell'incidente**: scegli persone e team, e corrisponde alle persone e ai team registrati come proprietari dell'evento. Far parte di un team proprietario dell'evento non conta. Un nuovo incidente, avviso, episodio, evento di manutenzione, monitor o policy di reperibilità viene confrontato con i proprietari e le etichette con cui viene creato, chiunque li aggiunga — il suo modulo, le sue regole del proprietario e delle etichette, la persona che l'ha creato, il suo monitor o la regola di raggruppamento che l'ha aperto — così il suo messaggio di creazione raggiunge i canali indicati da una regola del genere, e ciò che se ne dice nel frattempo segue quel messaggio. Un proprietario aggiunto in seguito fa corrispondere la regola da quell'aggiornamento in poi, e una regola che crea canali crea il canale in quel momento. Un valore archiviato, come una gravità o una policy di reperibilità, non viene proposto per una nuova condizione. Una regola che ne ha già uno lo mantiene, contrassegnato come **Archiviato**, e continua a corrispondere agli eventi che lo hanno. Un valore che il progetto non ha più, come una gravità o una policy eliminata, o una persona che se n'è andata, resta nella condizione: la scheda della regola e il suo passaggio **Condizioni** mostrano **Non più in questo progetto**, e lì puoi toglierlo. Sotto una condizione **Nome della policy di reperibilità**, il passaggio indica a quali policy corrispondono ora le sue parole, e **Usa invece «Policy di reperibilità»** la trasforma in una condizione **Policy di reperibilità** con quelle policy, che continua a trovarle anche dopo che sono state rinominate.

Una regola degli SLO pubblica le modifiche della policy del budget di errore di uno SLO: quando lo SLO entra in un livello, torna a uno meno grave o esce da tutti i livelli, e quando le sue distribuzioni vengono congelate o di nuovo consentite. Pubblica solo in canali esistenti, perché uno SLO non ha un canale tutto suo. Vedi [Pubblicare in Slack, Microsoft Teams, Mattermost e Matrix](/docs/slo/error-budget-policy#pubblicare-in-slack-microsoft-teams-mattermost-e-matrix).

Un canale creato dalla regola prende il nome dal suo record: l'incidente INC-42 riceve `inc-42`, l'avviso ALT-7 riceve `alt-7` e, in un progetto senza prefissi di numero, l'incidente 42 riceve `incident-42`. Il testo in **Prefisso del nome del canale** va davanti, quindi `prod-` dà `prod-inc-42`, e il modulo mostra il nome mentre scrivi. Per un evento di manutenzione, il prefisso prende il posto del suo prefisso di numero: SM-5 riceve `sm-5` e `maint-` dà `maint-5`. Slack accetta lettere minuscole, numeri, `-` e `_`, fino a 80 caratteri. Se esiste già un canale con quel nome, come quello di un altro progetto o uno archiviato, OneUptime aggiunge `-2`, `-3` e così via.

Una regola crea il suo canale la prima volta che un evento le corrisponde: quando l'evento viene creato, o più tardi, quando un aggiornamento lo fa corrispondere mentre è ancora aperto. Una regola per gli incidenti riconosciuti crea il canale quando l'incidente viene riconosciuto. Un incidente, un avviso o un episodio privato riceve un canale privato.

**Chi entra nel canale** elenca chi la regola aggiunge al suo canale, ognuno man mano che entra nel record, non solo quando il canale viene creato: **Persone reperibili, man mano che vengono allertate**, **Comandante dell'incidente e altri ruoli dell'incidente, man mano che vengono assegnati** (incidenti ed episodi di incidente) e **Proprietari, man mano che vengono aggiunti**, tutti spuntati per una nuova regola, e le persone, i team e le pianificazioni di reperibilità in **Invita anche** quando il canale viene creato. Il comandante dell'incidente viene di solito assegnato quando qualcuno riconosce per primo l'incidente, ed entra nel suo canale in quel momento. Una regola salvata prima che i ruoli dell'incidente avessero una casella propria li aggiunge quando aggiunge i proprietari o le persone reperibili, e la sua casella appare spuntata. Un canale esistente in cui una regola pubblica non riceve nessuno.

Per una pianificazione di reperibilità in **Invita anche**, chi è reperibile in essa quando il canale viene creato vi entra, come indicato nella pagina della pianificazione, e non viene chiamato. Per aggiungere persone solo ai canali di alcuni incidenti, dai a una seconda regola quelle condizioni e quelle persone, con lo stesso **Prefisso del nome del canale** della prima: le regole a cui un incidente corrisponde quando il suo canale viene creato condividono quel canale, e ognuna aggiunge le proprie persone.

Ogni aggiornamento successivo del record — un cambio di stato, una nota, un nuovo proprietario — viene pubblicato nei suoi canali, e nei canali esistenti indicati dalle sue regole finché le loro condizioni corrispondono, quando una regola che pubblica lì lo sceglie nel suo passaggio **Aggiornamenti**. Fanno eccezione un avviso o un incidente spostato dal suo episodio, e un avviso spostato dall'incidente a cui è collegato: il suo cambio di stato viene pubblicato solo nel suo canale, se ne ha uno, e l'episodio o l'incidente dice in un solo messaggio quanti si sono spostati. Un canale in cui pubblicano le vostre regole, informato di essi ma non dell'episodio o dell'incidente, ne viene informato una volta, in un solo messaggio che li nomina. Con **Archivia il canale quando l'incidente è risolto** attivo, o il suo equivalente per avvisi, episodi, eventi, monitor e policy di reperibilità, la regola che ha creato un canale lo archivia quando il record viene risolto, completato o eliminato, qualunque cosa dicano allora le sue condizioni. Un incidente, un avviso o un episodio creato già risolto non riceve un canale tutto suo; il suo messaggio di creazione va comunque nei canali indicati dalle tue regole. Vedi [Dichiarato già riconosciuto o risolto](/docs/incidents/declaring-incidents#dichiarato-già-riconosciuto-o-risolto).

Un incidente, un avviso, un episodio o un evento di manutenzione con un canale tutto suo ha **Apri in Slack** nell'intestazione della sua pagina in OneUptime, accanto ai pulsanti di stato. Apre quel canale in una nuova scheda, nell'app di Slack o nel browser. Un record con due canali suoi li elenca entrambi sotto il pulsante. Un record con canali sia in Slack sia in Microsoft Teams ha invece un solo pulsante **Apri canale**, che li elenca tutti. I canali esistenti in cui pubblicano le tue regole non vengono proposti.

Un canale resta leggibile: ogni evento viene pubblicato una volta sola, e il primo stato di un record è nel messaggio che annuncia il record, non in un messaggio a sé. Un'esecuzione di una policy di reperibilità è un solo messaggio, modificato man mano che l'esecuzione scala: chi è stato chiamato, quante volte e come, chi no e perché, e chi ha confermato. Un nuovo messaggio viene pubblicato solo quando qualcuno deve agire: una regola di escalation non ha raggiunto nessuno, o l'esecuzione è finita senza che nessuno confermasse. Chi non ha collegato il proprio account Slack a OneUptime viene aggiunto tramite l'account Slack con il suo indirizzo email. Chi non viene trovato in nessuno dei due modi, o è ospite in Slack, non può essere aggiunto a un canale; OneUptime lo dice una volta per canale, in un solo messaggio che li nomina tutti e viene modificato quando l'elenco cresce. Invia loro il link **Connect Slack account** di quel messaggio, così collegano il proprio account in un solo passaggio. Che i proprietari del record o gli iscritti alla pagina di stato siano stati informati resta nel suo feed in OneUptime.

Il messaggio che annuncia un incidente, un avviso, un episodio o un evento di manutenzione dice anche, sopra i suoi pulsanti, chi se ne occupa: chi ne è proprietario e, per un incidente, chi ricopre quale ruolo dell'incidente, gli avvisi collegati e la regola di incidente degli avvisi che lo ha dichiarato. Viene modificato quando uno di questi cambia. Ciò con cui il record nasce è detto lì, e non di nuovo in messaggi a sé: un incidente dichiarato da un avviso, con una regola del proprietario e un Incident Commander, è un solo messaggio nel suo canale, non uno per l'avviso, uno per i proprietari e uno per il ruolo. Un ruolo, un proprietario o un avviso che arriva dopo viene pubblicato come aggiornamento. Il feed del record in OneUptime conserva una voce per ciascuno.

Per incidenti, avvisi, episodi e manutenzioni programmate pubblicati in canali esistenti, attiva **Pubblica gli aggiornamenti successivi in un thread** nel passaggio **Aggiornamenti** della regola per raccogliere gli aggiornamenti di ciascun elemento come risposte sotto il suo primo messaggio. Attiva **Mostra anche gli aggiornamenti chiave nel canale** per riportare nel feed del canale anche gli aggiornamenti chiave e gli allarmi di reperibilità mantenendoli nel thread. Fissare o reagire a una risposta in uno di questi thread salva la nota sull'elemento corrispondente.

**Impostazioni del progetto** > **Area di lavoro** > **Slack** elenca i canali che OneUptime può vedere, con **Invia prova** accanto a ciascuno. OneUptime entra da solo in un canale pubblico la prima volta che vi pubblica. Un canale privato viene elencato, e può ricevere messaggi, solo dopo che l'app di OneUptime vi è stata invitata in Slack.

Una regola di notifica può appartenere a dei team. **Team responsabili**, sotto **Altri campi**, la riserva ai team che scegli: solo i loro membri e gli Amministratori del progetto possono modificarla o eliminarla, e tutti gli altri che vedono le regole la vedono in sola lettura. Vedi [Regole che appartengono a dei team](/docs/permissions/index#regole-che-appartengono-a-dei-team).

### Argomenti dei canali

Un canale che una regola crea per un incidente, un avviso, un episodio o un evento di manutenzione dice nel suo argomento, accanto al nome, a che punto è il record: gravità, stato, Incident Commander e titolo, per esempio "Critical Incident · Acknowledged · Incident Commander: Jane Doe · Payment API latency spike". I nomi sono quelli del tuo progetto: le sue gravità, i suoi stati e il nome del suo ruolo dell'incidente principale. L'argomento di un avviso non nomina alcun Incident Commander, e quello di un evento di manutenzione dice il suo stato e il suo titolo. Un titolo troppo lungo per l'argomento viene accorciato. OneUptime imposta l'argomento prima che chiunque entri nel canale e lo cambia pochi secondi dopo che uno di questi cambia, una sola volta per le modifiche fatte insieme; Slack annota ogni modifica nel canale. Un argomento che qualcuno imposta in Slack è suo: OneUptime lo lascia com'è finché non viene cancellato. Un canale archiviato quando il suo record viene risolto mantiene l'argomento che aveva. Per lasciare l'argomento alle persone, disattiva **Mantieni aggiornato l'argomento del canale** in **Altri campi** nel passaggio **Destinazione** della regola.

### Descrizioni nei messaggi

Il messaggio che annuncia un record contiene la sua descrizione, e così il messaggio che dice che la descrizione è stata modificata. Quando le tue descrizioni sono lunghe, scegli quanto ne pubblica una regola: **Descrizione nei messaggi**, sotto **Altri campi** nel passaggio **Aggiornamenti** della regola, o nel passaggio **Destinazione** per la regola di un monitor.

| Scelta | Che cosa legge il canale |
| --- | --- |
| **Descrizione completa** | Tutta, così come è scritta in OneUptime. Una nuova regola parte da qui. |
| **Prime righe** | Le prime 5 righe, fino a 300 caratteri, e un link alla pagina del record, dove c'è il resto. |
| **Nessuna descrizione** | Tutto il resto del messaggio: il titolo, la gravità, lo stato, chi se ne occupa e i pulsanti. |

La scelta riguarda solo la descrizione: la causa principale e le note di rimedio restano nel messaggio, e pulsanti, reazioni e thread funzionano allo stesso modo. Quando due regole pubblicano un record nello stesso canale, il canale riceve la più lunga delle due. La pagina del record e il suo feed in OneUptime hanno sempre la descrizione intera. Le regole per gli SLO e per i casi di sicurezza non hanno questa scelta, perché i loro messaggi non contengono una descrizione.

In una regola creata tramite l'API o con Terraform, la scelta è `descriptionToPost`: `Full`, `FirstLines` o `None`. Una regola che non ce l'ha pubblica la descrizione completa.

Per scrivere un messaggio con parole tue, fallo pubblicare da un flusso di lavoro quando viene creato un record: vedi [Slack](/docs/workflows/components#slack). Un messaggio così non ha i pulsanti **Acknowledge** e **Resolve**, quindi tieni una regola per quelli.

### Messaggi di reperibilità

A ogni cambio turno, i canali di una policy di reperibilità vengono a sapere chi è reperibile, in una riga:

> 📞 @ana is now on call for Payments until tomorrow at 5:50 PM, then @bob.

- Payments rimanda alla policy in OneUptime. Quando la policy chiama più di una pianificazione, la riga nomina anche la pianificazione: Payments (Primary).
- Una persona viene nominata con il suo nome Slack una volta che ha collegato il proprio account Slack a OneUptime, e con il suo nome in OneUptime fino ad allora, in ogni riga di reperibilità: cambi turno, sostituzioni e persone aggiunte alla policy o rimosse. Una persona invitata che non è ancora entrata nel progetto viene nominata con il nome scritto con il suo invito, o come "someone who hasn't joined the project yet", mai con il suo indirizzo e-mail, qui e nel feed della policy. Una persona senza nome in OneUptime viene nominata con la parte del suo indirizzo e-mail che precede la @. Gli orari sono mostrati nel fuso orario di ciascun lettore.
- Quando più regole di escalation della policy chiamano la stessa pianificazione, ogni cambio turno viene pubblicato una volta, non una volta per regola.

Una regola pubblica ciò che ha scelto nel suo passaggio **Aggiornamenti**, e una nuova regola parte da **Solo aggiornamenti chiave**: chi è reperibile ora, e quando non lo è nessuno. Lo stesso vale per una regola creata tramite l'API o con Terraform che omette `updatesToPost`: invia `"updatesToPost": null` per ogni aggiornamento. Una modifica che omette `updatesToPost` mantiene gli aggiornamenti che la regola pubblica.

| Aggiornamento | Cosa viene a sapere il canale |
| --- | --- |
| **Chi è reperibile ora** | La riga qui sopra, a ogni cambio turno, e quando la persona reperibile entra nel progetto durante il suo turno: "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." E quando inizia una sostituzione il cui sostituto non è ancora entrato nel progetto, perché allora la persona assente resta reperibile: "📞 @ana is still on call for Payments until tomorrow at 5:50 PM. Ivy was to cover for @ana until tomorrow at 9:00 AM, but hasn't joined the project yet." |
| **Chi è reperibile dopo** | Chi subentra al prossimo cambio turno, e quando: alla fine di quella riga, o in una riga a sé per una regola che non pubblica chi è reperibile ora. Quando la persona successiva non è ancora entrata nel progetto, non subentra nessuno, e la riga dice perché: "📞 @ana is now on call for Payments until tomorrow at 5:50 PM, then nobody: Ivy is next but hasn't joined the project yet." |
| **Nessuno reperibile** | Una pianificazione rimasta senza nessuno reperibile, così gli avvisi che la raggiungono non chiamano nessuno: "⚠️ Nobody is on call for Payments until tomorrow at 5:50 PM, when @bob takes over." Anche il turno di chi non è ancora entrato nel progetto, perché nulla lo avvisa finché non entra: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." |
| **Sostituzioni utente** | Una sostituzione aggiunta, modificata o annullata: chi è assente e chi sostituisce. |
| **Modifiche alla policy** | Pianificazioni, persone e team aggiunti alle sue regole di escalation o rimossi. |
| **Proprietari** | Proprietari aggiunti e rimossi. |

Un canale riceve un solo messaggio per cambio turno, anche quando due regole vi pubblicano. Una regola di reperibilità salvata prima che le regole scegliessero i propri aggiornamenti li pubblica tutti, come prima.

Un nome non notifica nessuno, così un canale che riceve ogni cambio turno non viene sollecitato a ognuno. Per notificare la persona che entra in reperibilità, attiva **Menzionare la persona che entra in reperibilità** nel passaggio **Aggiornamenti** della regola: la riga del cambio turno la menziona allora, una volta che ha collegato il proprio account Slack a OneUptime. Chi viene dopo non viene mai menzionato, né chi non ha collegato il proprio account. L'interruttore compare finché la regola pubblica **Chi è reperibile ora**, ed è disattivato per una nuova regola.

## Chi è nel canale di un record

Un incidente, un avviso, un episodio o un evento di manutenzione con un canale Slack tutto suo ha una scheda **Canale Slack** nella sua pagina in OneUptime. La scheda mostra il canale, come link che lo apre in Slack, se è privato e chi c'è, tu per primo. Dalla scheda, senza un amministratore di Slack:

- **Entra nel canale** ti aggiunge, quando non sei nel canale.
- **Aggiungi persone** apre un elenco delle persone e dei team del progetto: scegli una persona per aggiungerla, o un team per aggiungere tutti i suoi membri.

L'app di OneUptime li aggiunge, come aggiunge le persone del canale di una regola. L'app resta nei canali che crea, quindi funziona anche per un canale privato che tutti hanno lasciato.

- **Chi può aggiungere persone.** Chi può modificare il record: **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore degli incidenti** e **Membro degli incidenti** per un incidente, oppure **Edit Incident** in un ruolo personalizzato, e lo stesso permesso per un avviso, un episodio o un evento (per esempio **Edit Alert**). Gli altri vedono chi è nel canale e come entrarci.
- **Chi può essere aggiunto.** Qualcuno che OneUptime trova in Slack: dall'account Slack che ha collegato, oppure dall'indirizzo email che Slack ha per lui. La scheda nomina chi non ha potuto aggiungere, e perché, come un ospite che Slack tiene fuori dal canale.
- **Cosa viene registrato.** Chi è stato aggiunto, e da chi, nel feed del record (**Membro aggiunto al canale**) e in **Impostazioni del progetto** > **Notifiche** > **Log di notifica**, nella scheda **Area di lavoro**.
- **Togliere qualcuno.** OneUptime aggiunge soltanto: togli qualcuno dal canale in Slack.

## Provare una regola

**Testa la regola** nella riga di una regola pubblica un messaggio di prova di quella regola nei canali che indica, così puoi vederlo arrivare. **Notifica di test inviata** dice dove guardare quando il test è partito, e **Test non riuscito** dice perché quando non è partito. Se la regola crea un canale per ogni evento, anche il test ne crea uno vero, con il prefisso della regola e cinque lettere a caso, ad esempio `prod-abcde`, e ti invita: la finestra lo dice prima che il test parta. Il canale resta dopo il test; archivialo in Slack quando hai finito.

Come **Invia prova** accanto a un canale in **Impostazioni del progetto** > **Area di lavoro** > **Slack**, richiede il permesso di creare regole di notifica: **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore delle impostazioni**, **Membro delle impostazioni**, oppure **Create Workspace Notification Rule** e **Read Workspace Notification Rule** in un ruolo personalizzato. Per chi può solo vedere le regole, come un **Visualizzatore**, **Testa la regola** è bloccato, e il suo suggerimento dice cosa serve; l'API rifiuta la sua prova con "You do not have permission to send test notifications in this project." Su OneUptime Cloud, provare una regola richiede il piano **Growth**, come aggiungerne una.

Su OneUptime Cloud, anche **Invia prova** accanto a un canale richiede il piano **Growth**, perché pubblicare in un canale è ciò che fanno regole e riepiloghi. **Invia prova ora** su un riepilogo richiede il permesso di creare riepiloghi (**Create Workspace Notification Summary** e **Read Workspace Notification Summary** in un ruolo personalizzato) e, su OneUptime Cloud, il piano **Growth**; per chiunque altro è bloccato, e il suo suggerimento dice cosa serve. Un client MCP collegato con accesso in sola lettura non può inviare alcuna prova.

## Riepiloghi

La scheda **Riepilogo** di **Incidenti** > **Area di lavoro** > **Slack** (e di **Avvisi**) pubblica un riepilogo periodico nei canali che indichi: quanti incidenti o avvisi ci sono stati, quanto in fretta sono stati riconosciuti e risolti, e un elenco con i link. Un incidente, un avviso o un episodio privato conta come gli altri, ma l'elenco ne riporta solo il numero con il link, come in `INC-7 (private incident)`: non tutti nel canale possono aprirlo. Un nuovo riepilogo esce ogni settimana e copre gli ultimi 7 giorni. Lascia vuoto **Invia il primo report alle** e il primo esce alle 09:00 all'inizio della settimana, del giorno o del mese successivo; il modulo dice quando.

Un riepilogo esce secondo l'orologio del suo **Fuso orario**, che parte dal tuo. Lì mantiene la sua ora del giorno tutto l'anno: uno impostato per le 09:00 a Berlino esce ancora alle 09:00 a Berlino dopo il cambio dell'ora legale, e anche le date del suo messaggio sono quelle di Berlino. Tramite l'API, invia `timezone` come nome di fuso orario IANA, come `Europe/Berlin`. Un riepilogo creato senza fuso orario prende quello del profilo di chi l'ha creato, oppure UTC quando lo crea una chiave API.

Il modulo di un riepilogo ha quattro passaggi: **Informazioni di base** (il nome e i canali), **Pianificazione**, **Contenuto** (**Cosa includere**) e **Filtri** (quali incidenti o avvisi conta).

**Invia prova ora** sulla riga di un riepilogo lo pubblica subito. **Riepilogo inviato** dice che ogni canale l'ha ricevuto; **Test non riuscito** dice quanti canali no, ed elenca ciascuno sotto il suo motivo, ad esempio un canale non trovato. I canali che hanno ricevuto il test lo tengono. Il risultato di ogni canale, di un test o di un invio programmato, è una riga nella scheda **Area di lavoro** di **Impostazioni del progetto** > **Notifiche** > **Log di notifica**: **Successo**, o **Errore** con il perché sotto **Motivo**. **Ultimo invio** avanza solo quando almeno un canale ha ricevuto il riepilogo.

## Regole di notifica sotto il piano Growth

Su OneUptime Cloud, le regole di notifica e i riepiloghi sono disponibili dal piano **Growth** in su. Un progetto al di sotto conserva le regole e i riepiloghi che ha già, e questi continuano a pubblicare in Slack. Per questo la pagina **Slack** di ogni prodotto (Incidenti, Avvisi, Manutenzione programmata, Reperibilità, Monitor) mostra la nota sul piano con questi elencati sotto (**Regole di notifica ancora configurate**, **Riepiloghi ancora configurati**): elimina una regola, oppure disattiva o elimina un riepilogo. Aggiungere o modificare regole e riepiloghi richiede **Growth**.

## Ricevere chiamate in Slack

Per essere chiamato con un messaggio diretto quando sei di reperibilità, aggiungi Slack ai tuoi metodi di notifica:

:::steps
1. Collega il tuo account Slack (vedi [Collegare Slack](#collegare-slack)).
2. Vai in **Impostazioni utente** > **Metodi di notifica**, apri la scheda **App dell'area di lavoro** e fai clic su **Aggiungi account Slack**.
3. Fai clic su **Invia messaggio di prova** nella sua riga. Il messaggio arriva nei tuoi messaggi diretti di Slack.
:::

Aggiungerlo lo inserisce subito nelle tue regole di reperibilità, quindi da quel momento le chiamate ti raggiungono in Slack. Cambia quali chiamate riceve in **Impostazioni utente** > **Come contattarmi**.

## Salvare i messaggi come note

Reagisci a un messaggio nel canale di un incidente, di un avviso, di un episodio o di un evento di manutenzione, e OneUptime lo salva come nota su quel record, poi lo conferma con una risposta nel thread:

| Reazione | Salvato come |
| --- | --- |
| 📌 Un'emoji di puntina, o il comando **Pin to channel** di Slack | Una nota privata, che può leggere solo chi può vedere il record |
| 📢 Un'emoji di megafono o di altoparlante | Una nota pubblica, mostrata sulla pagina di stato. Solo incidenti ed eventi di manutenzione. Su un incidente privato, una nota privata, e la conferma dice perché. Quando le note pubbliche del progetto richiedono un'approvazione, viene mostrata solo una volta approvata, e la conferma dice chi attende: vedete [Approvazione delle note pubbliche](/docs/incidents/notes-owners-and-feed#approvazione-delle-note-pubbliche). |

La nota riprende il messaggio così come Slack lo mostrava: la formattazione, i link e il codice, le persone e i canali che menziona con il loro nome, e i file e le immagini come link. Una nota pubblica lascia fuori i file e le immagini, perché si aprono solo per il tuo team.

Sono le parole di chi ha scritto il messaggio: il suo nome in OneUptime se il suo account Slack è collegato, altrimenti il nome che mostra Slack. Una nota privata viene collocata nella cronologia al momento in cui il messaggio è stato pubblicato, per quanto tempo dopo venga salvata. Una nota pubblica viene collocata al momento in cui viene salvata, cioè quando la pagina di stato la mostra. La cronologia dice chi l'ha salvata. La nota non viene ripubblicata nel canale, dove il messaggio c'è già.

La nota viene salvata a tuo nome, con i tuoi permessi. Se il tuo account Slack non è ancora collegato, OneUptime ti chiede di collegarlo, in un messaggio che vedi solo tu, con un pulsante che salva il messaggio non appena l'hai fatto. Un messaggio viene salvato una sola volta, per quante persone reagiscano.

## Il comando /oneuptime

OneUptime ha un solo comando in Slack, `/oneuptime`. La parola che scrivi dopo dice cosa fare; qualsiasi altra cosa dopo è una domanda per OneUptime AI.

| Comando | Cosa fa |
| --- | --- |
| `/oneuptime help` | Elenca i comandi, con esempi. |
| `/oneuptime incident [title or number]` | Apre il modulo dell'incidente, con il titolo compilato. Il numero di un incidente, come `42` o `INC-42`, mostra invece quell'incidente: vedi [Gestire un incidente da Slack](#gestire-un-incidente-da-slack). |
| `/oneuptime maintenance [title]` | Apre il modulo della manutenzione programmata, con il titolo compilato. |
| `/oneuptime oncall` | Elenca chi è reperibile in questo momento in ogni pianificazione di reperibilità che puoi vedere, fino a quando, e chi è il prossimo. |
| `/oneuptime page [who] [message]` | Chiama le persone che menzioni con @ per il tuo messaggio, oppure apre un modulo per scegliere chi chiamare. Vedi [Chiamare qualcuno da Slack](#chiamare-qualcuno-da-slack). |
| `/oneuptime ask [question]`, o qualsiasi domanda | OneUptime AI risponde su log, trace, metriche, incidenti e monitor. |

Le risposte a `help` e `oncall` sono messaggi che vedi solo tu, sotto il comando. Una prima parola che sembra un comando scritto male, come `incidnet`, riceve il comando a cui somiglia, non una risposta di OneUptime AI. I moduli di incidente e di manutenzione agiscono a tuo nome: vedi [Creare incidenti e manutenzioni da Slack](#creare-incidenti-e-manutenzioni-da-slack).

> [!NOTE]
> `/oneuptime incident` e `/oneuptime maintenance` sostituiscono `/incident` e `/maintenance`, che potevano entrare in conflitto con i comandi con lo stesso nome di altre app Slack. Un'app Slack creata da un manifest precedente li mantiene, e aprono gli stessi moduli, finché l'app non viene aggiornata: vedi [App create da un manifest più vecchio](/docs/self-hosted/slack-integration#app-create-da-un-manifest-più-vecchio).

## La home di OneUptime in Slack

Apri OneUptime da **Apps** nella barra laterale di Slack: la sua scheda **Home** mostra cosa succede nel progetto, come puoi vederlo tu, e viene riletta ogni volta che la apri.

- **La tua reperibilità.** Le pianificazioni di reperibilità in cui sei reperibile adesso, e fino a quando, oppure il tuo prossimo turno.
- **Cosa è aperto.** Gli incidenti e gli avvisi aperti più recenti che puoi leggere, ciascuno con un link alla sua pagina in OneUptime.
- **I suoi pulsanti.** **Declare incident**, **Schedule maintenance** e **Page someone** aprono gli stessi moduli di `/oneuptime incident`, `/oneuptime maintenance` e `/oneuptime page`, e **Who's on call** risponde come `/oneuptime oncall`.

La home legge come te, quindi richiede il tuo account Slack collegato. Finché non lo è, la home mostra un pulsante **Connect Slack account**, e ti mostra la tua home non appena lo hai collegato.

In un workspace Slack collegato a più di un progetto, la home mostra un progetto alla volta. Se il tuo account Slack è collegato in due o più di essi, il menu **Switch project**, accanto al nome del progetto, elenca gli altri di cui sei membro. Scegline uno per vederne la home, e da allora la home si apre su quello, finché ne sei ancora membro. Finché non ne scegli uno, mostra quello dei tuoi progetti che è stato collegato a Slack per primo.

Quando qualcuno aggiunge OneUptime a un canale, vi pubblica un saluto: come fargli una domanda e dove aggiungere una regola di notifica che pubblica nel canale. La prima volta che apri la sua scheda **Messages**, ti dà il benvenuto lì: cosa fa in Slack e come iniziare.

## Chiedere a OneUptime AI da Slack

Fai domande su log, trace, metriche, incidenti e monitor in linguaggio naturale. Menziona OneUptime con @ in un canale, o mandagli un messaggio diretto, e risponde nel thread. `/oneuptime ask which monitors are down?` pubblica la sua risposta nel canale. Entrambi richiedono il tuo account Slack collegato e l'IA attivata per il progetto. Le risposte in Slack si limitano a leggere: se gli chiedi una modifica, OneUptime AI ti dice come farla da Slack, per esempio con `/oneuptime incident` o con i pulsanti dei messaggi di OneUptime, oppure rimanda a Chiedi all'IA per tutto il resto. Se chiedi nel canale di un incidente o di un avviso, risponde su quell'incidente o quell'avviso. Può leggere anche con i [server MCP esterni](/docs/ai/external-mcp-servers#in-slack-e-microsoft-teams) del tuo progetto, nella misura in cui può farlo il tuo account OneUptime collegato: solo con i loro strumenti che leggono. Vedi [Chiedi all'IA](/docs/ai/ask-ai).

OneUptime risponde solo a ciò che è rivolto a lui.

- **Nella tua conversazione, basta rispondere.** Una domanda che fai in un canale, non in un thread, apre una conversazione nel thread sotto di essa: rispondi lì per chiedere altro senza menzionare di nuovo OneUptime, e chiunque altro si unisce menzionandolo.
- **In qualsiasi altro thread, menziona OneUptime.** Sotto il messaggio di un incidente, per esempio, menzionalo ogni volta: ciò che le persone si scrivono lì tra loro non riceve risposta.
- **Se il tuo account Slack non è collegato.** OneUptime ti chiede una volta per conversazione di collegarlo, in un messaggio che vedi solo tu, con un pulsante **Connect Slack account**.

## Creare incidenti e manutenzioni da Slack

`/oneuptime incident` e `/oneuptime maintenance` aprono un modulo che compili e invii a tuo nome: come l'account OneUptime a cui è collegato il tuo account Slack (vedi [Collegare Slack](#collegare-slack)), con i permessi di quell'account nel progetto. Se il tuo account Slack non è collegato, o il tuo account OneUptime non è più membro del progetto, OneUptime ti dice cosa fare dove hai eseguito il comando, in un messaggio che vedi solo tu, e nessun modulo si apre. Le scorciatoie **Create New Incident** e **Create Scheduled Event** aprono gli stessi moduli. Quando ne invii uno, OneUptime conferma ciò che hai creato nel canale da cui hai aperto il modulo, oppure, per un modulo aperto dalla scheda **Home** dell'app o da una scorciatoia, dove non c'è un canale, nella scheda **Messages** dell'app.

- **Chi può usarli.** Le persone che possono dichiarare un incidente o creare un evento di manutenzione in OneUptime: **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore degli incidenti** e **Membro degli incidenti** per un incidente (**Create Incident** in un ruolo personalizzato), e **Amministratore della manutenzione programmata** e **Membro della manutenzione programmata** per un evento (**Create Scheduled Maintenance**). A chiunque altro viene detto dove lo ha eseguito, e nessun modulo si apre.
- **Cosa offre un modulo.** Ogni elenco — gravità, monitor, stati dei monitor, policy di reperibilità ed etichette — contiene ciò che puoi leggere, come lo stesso elenco in OneUptime: con un ruolo limitato ad alcune etichette, i monitor e le policy di reperibilità che portano quelle etichette. Un elenco che non puoi leggere affatto viene omesso dal modulo. Le policy di reperibilità archiviate non vengono mai offerte.
- **Di cosa tratta l'incidente.** Nel modulo dell'incidente, **Affected Resources** cerca tra host, dispositivi di rete, cluster, database, risorse cloud e servizi del progetto mentre scrivi, tra quelli che puoi leggere, e collega quelli che scegli all'incidente: OneUptime AI indaga e corregge ciò a cui un incidente è collegato (vedi [Su quali incidenti agiscono le correzioni di un cluster](/docs/ai/ai-sre#su-quali-incidenti-agiscono-le-correzioni-di-un-cluster)). Il modulo omette il campo quando non puoi leggerne nessuno, o quando il progetto non ne ha. I monitor vengono collegati solo quando li scegli nell'elenco dei monitor del modulo, come dice quell'elenco: un monitor collegato a un incidente che dichiari sospende i suoi controlli finché l'incidente non è risolto, a meno che non sia impostato per continuare il monitoraggio durante gli incidenti (vedi [Monitoraggio mentre un incidente è aperto](/docs/incidents/declaring-incidents#monitoraggio-mentre-un-incidente-è-aperto)). Il messaggio che dice che l'incidente è stato creato nomina ciò a cui è collegato. Una risorsa che hai scelto e che non può più essere collegata (eliminata, archiviata o che non puoi più vedere) viene omessa, e lo sai solo tu.
- **Nel canale proprio di un avviso.** Nel canale che OneUptime ha creato per un avviso, finché l'avviso è aperto, il modulo dice che l'incidente viene dichiarato da quell'avviso, e parte dal titolo dell'avviso e dalle risorse a cui è collegato che puoi vedere. L'incidente viene collegato all'avviso, come uno dichiarato dalla pagina dell'avviso, i proprietari dell'avviso ne sono anche proprietari, e l'incidente di un avviso privato è anch'esso privato. Quando non puoi collegare avvisi a incidenti, l'incidente viene dichiarato senza il collegamento, e ti viene detto perché.
- **Iscritti alla pagina di stato.** Il modulo dell'incidente chiede **Notify Status Page Subscribers**, subito dopo i suoi monitor, con o senza spunta come il tuo progetto fa partire la casella in OneUptime (vedi [Notifiche agli iscritti](/docs/incidents/settings#notifiche-agli-iscritti)), e l'incidente viene dichiarato come la lasci. Non viene chiesto per l'incidente di un avviso privato, che nessuna pagina di stato mostra. Il messaggio che dice che l'incidente è stato creato dice se gli iscritti alla pagina di stato verranno notificati, nominando le pagine di stato (una che non puoi leggere viene contata, mai nominata), o perché no: la casella era senza spunta, l'incidente è privato o non ha monitor, nessuna pagina di stato mostra i suoi monitor, o quelle pagine non hanno ancora iscritti. Quando la casella era senza spunta, dice anche come avvisarli più tardi.
- **In quale stato parte l'incidente.** Un incidente dichiarato dal modulo è dichiarato a mano, come uno dichiarato in OneUptime. In un progetto che fa partire riconosciuti gli incidenti dichiarati a mano, parte riconosciuto quando non scegli alcuna policy di reperibilità, quindi non avvisa nessuno: il modulo lo dice sotto le sue policy di reperibilità, e il messaggio che dice che l'incidente è stato creato dice che è stato riconosciuto già al momento della dichiarazione. Scegli una policy perché le sue persone vengano avvisate. Vedi [Incidenti dichiarati a mano](/docs/incidents/states-and-severities#incidenti-dichiarati-a-mano).
- **Cosa può indicare un modulo.** L'incidente o l'evento viene creato con i tuoi permessi e attribuito a te. Un monitor, una policy di reperibilità, un'etichetta, una gravità o uno stato che non puoi leggere, o uno di un altro progetto, viene rifiutato come uno che il progetto non ha, anche da un modulo aperto prima che il tuo accesso cambiasse, e non viene creato nulla. OneUptime ti spiega il motivo nel canale, in un messaggio che vedi solo tu.

**Execute On-Call Policy** su un incidente, un avviso o un episodio funziona allo stesso modo: richiede il permesso di eseguire una policy di reperibilità (**Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore della reperibilità** e **Membro della reperibilità**, oppure **Execute On-Call Policies** in un ruolo personalizzato) e di leggere quell'incidente, avviso o episodio, e offre le policy di reperibilità attive che puoi leggere, per sceglierne una o più. Ogni policy che scegli avvisa le sue persone finché una di loro non risponde o l'incidente, l'avviso o l'episodio non viene risolto, anche se qualcuno l'ha già riconosciuto, e il modulo lo dice sotto il suo elenco. Se una non può partire, le altre partono comunque, e un messaggio che vedi solo tu la nomina, con il motivo.

## Chiamare qualcuno da Slack

`/oneuptime page @nawaz The checkout API is throwing 500s` chiama subito Nawaz. Riceve una telefonata, un SMS, una notifica push o un'email, come dice il suo «Come contattarmi», e ognuna gli dice chi lo ha chiamato, tramite quale team o pianificazione, e il tuo messaggio. Il punto in cui esegui il comando decide di cosa tratta la chiamata:

- **Nel canale proprio di un incidente o di un avviso**, quello che OneUptime ha creato per esso, la chiamata riguarda quell'incidente o quell'avviso, e non viene creato nulla di nuovo. Lì il messaggio è facoltativo: basta `/oneuptime page @nawaz`. Le persone che chiami vengono chiamate finché una di loro non risponde, dalla chiamata o confermando l'incidente o l'avviso; se lo conferma qualcun altro la chiamata non si ferma, mentre risolverlo la ferma.
- **Ovunque altrove**, come in un altro canale, in un messaggio diretto, nella scheda **Home** dell'app o nel canale di un incidente o di un avviso già risolto, OneUptime crea un avviso il cui titolo è il tuo messaggio, e chiama finché qualcuno non conferma l'avviso. Lo dice il modulo, e anche la risposta che vedi solo tu prima che qualcuno venga chiamato.
- **Chi viene chiamato subito.** Le persone che menzioni con @, e chi è reperibile nelle pianificazioni seguite da un gruppo di utenti che menzioni con @ (vedi [Gruppi di utenti di reperibilità](#gruppi-di-utenti-di-reperibilità)), quando le segue un messaggio, oppure senza messaggio nel canale proprio di un incidente o di un avviso. OneUptime riconosce una persona dall'account OneUptime a cui è collegato il suo account Slack, oppure dall'indirizzo email che Slack ha per lei. Nessuno al di fuori del progetto viene chiamato.
- **Tutto il resto apre un modulo.** Senza nessuno menzionato con @, senza messaggio dove la chiamata ne richiede uno, con `@here`, con un gruppo di utenti che non segue nessuna pianificazione di reperibilità che puoi vedere, o con una persona che OneUptime non riesce a riconoscere, si apre il modulo **Page someone** con quello che hai scritto già compilato, e dice chi non è riuscito a scegliere. Nel canale proprio di un incidente o di un avviso, si apre con quell'incidente o quell'avviso. Scegli persone, un team, una pianificazione di reperibilità, che chiama chi è reperibile in essa in quel momento, o una policy di reperibilità, che chiama tramite le sue regole di escalation, e invialo. Un nome che scrivi per primo, come in `/oneuptime page Primary The disk is full`, sceglie la pianificazione, il team o la policy con quel nome.
- **Dove si vede.** Il canale mostra la chiamata come un solo messaggio, tenuto aggiornato: chi è stato chiamato e come, ogni team con il suo nome seguito dalle sue persone, il tuo messaggio, e chi ha confermato. Dove OneUptime non può pubblicare, come in un canale privato in cui non è stato invitato, un messaggio che vedi solo tu dice chi è stato chiamato, con un link all'incidente o all'avviso.
- **Chi può chiamare.** Nel canale proprio di un incidente o di un avviso, chiunque possa eseguire una policy di reperibilità (**Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore della reperibilità** e **Membro della reperibilità**, oppure **Execute On-Call Policies** in un ruolo personalizzato) e leggere quell'incidente o quell'avviso. Ovunque altrove la chiamata crea un avviso, quindi richiede anche il permesso di crearne uno: **Proprietario del progetto**, **Amministratore del progetto** e **Membro del progetto**, oppure **Membro della reperibilità** insieme ad **Membro degli avvisi** (**Execute On-Call Policies** e **Create Alert** in un ruolo personalizzato). Chiamare direttamente persone, un team o una pianificazione, senza una policy di reperibilità dietro la chiamata, richiede anche l'accesso a tutte le policy di reperibilità del progetto. A chiunque altro viene detto dove ha eseguito il comando, e nessuno viene chiamato. Su OneUptime Cloud, chiamare richiede il piano Growth: al di sotto, OneUptime indica il piano necessario, e nessuno viene chiamato.

Per tenere informate alcune persone mentre altre rispondono, chiamale come osservatori. Nel canale proprio di un incidente o di un avviso, scrivi `as observers` dopo chi chiamare, come in `/oneuptime page @oversight as observers Team Y is on it`, oppure scegli **Observers: keep them informed** sotto **Page them as** nel modulo. La loro chiamata dice che sono osservatori, e confermarla dice solo che l'hanno vista: l'incidente o l'avviso non viene confermato, la chiamata di nessun altro si ferma, e dove la chiamata è mostrata, dice che sono chiamati come osservatori. Una chiamata per qualcosa di nuovo ha bisogno di qualcuno che risponda, quindi altrove `as observers` viene rifiutato e nessuno viene chiamato.

## Gruppi di utenti di reperibilità

Mantieni un gruppo di utenti Slack, come `@payments-oncall`, uguale a chi è reperibile in una o più pianificazioni di reperibilità, così chiunque può menzionarlo con @ per raggiungerli. OneUptime cambia i membri del gruppo a ogni passaggio di consegne e sostituzione, e lo controlla ogni 15 minuti.

:::steps
### Collegare un gruppo di utenti a una pianificazione

Apri la pianificazione in **Reperibilità** > **Pianificazioni di reperibilità**. Nella sua scheda **Gruppi di utenti Slack**, fai clic su **Collega gruppo di utenti**, poi scegli uno dei gruppi di utenti della tua area di lavoro, oppure **Crea un nuovo gruppo di utenti** con un nome e un handle. I suoi membri vengono sostituiti subito da chi è reperibile.

### Collegarlo anche alla pianificazione secondaria

Per un gruppo che contenga la reperibilità primaria e quella secondaria, collega lo stesso gruppo anche nella pagina della pianificazione secondaria. Un gruppo può seguire qualsiasi numero di pianificazioni.
:::

- **Cosa mostra la scheda.** Chi c'è ora in ogni gruppo, le altre pianificazioni che segue e se è **Aggiornato**. Chi è reperibile ma non può entrare nel gruppo viene indicato, con il motivo: OneUptime trova una persona dal suo account Slack collegato, oppure dall'indirizzo email che Slack ha per lei, e Slack esclude gli ospiti dai gruppi di utenti.
- **Nessuno reperibile.** Slack non può tenere un gruppo di utenti vuoto, quindi OneUptime disattiva il gruppo finché qualcuno non è reperibile, poi lo riattiva.
- **Chiamarlo.** `/oneuptime page @payments-oncall The checkout API is down` chiama chi è reperibile nelle pianificazioni seguite dal gruppo. Vedi [Chiamare qualcuno da Slack](#chiamare-qualcuno-da-slack).
- **Cosa serve a Slack.** I gruppi di utenti fanno parte dei piani a pagamento di Slack, e un'area di lavoro può permettere solo ai suoi proprietari e amministratori di modificarli: la scheda dice quale dei due, e cosa fare. Se Slack è stato collegato prima che OneUptime potesse mantenere i gruppi di utenti, collegalo di nuovo una volta in **Impostazioni del progetto** > **Area di lavoro** > **Slack**.
- **Chi può collegarne uno.** I ruoli che possono modificare le pianificazioni: **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore della reperibilità** e **Membro della reperibilità**, oppure **Edit On-Call Schedule** in un ruolo personalizzato. Su OneUptime Cloud, collegarne uno richiede il piano **Growth**.
- **In un'organizzazione Slack Enterprise.** Quando OneUptime è aggiunto a due o più dei suoi workspace, **Collega gruppo di utenti** chiede prima in quale **Spazio di lavoro Slack** si trova il gruppo, poi elenca i gruppi di utenti di quel workspace. La scheda indica il workspace di ogni gruppo, e OneUptime mantiene lì il gruppo aggiornato.
- **Scollegare.** OneUptime smette di modificare il gruppo. Il gruppo e i suoi membri restano in Slack come sono.

## Gestire un incidente da Slack

Il messaggio di un incidente ha quattro pulsanti, **Acknowledge Incident**, **Resolve Incident**, **Add Note** e **View Incident**, e il resto nel suo menu, il pulsante con tre puntini che li segue:

| Voce del menu | Cosa fa |
| --- | --- |
| **Change Severity** | Imposta la gravità dell'incidente. |
| **Change Incident State** | Porta l'incidente a uno stato successivo. |
| **Assign Role** | Dà a qualcuno un ruolo nell'incidente, come **Incident Commander**. Un ruolo per una sola persona passa a lei. |
| **Page Someone** | Chiama persone, un team, chi è reperibile in una pianificazione, o una policy di reperibilità per l'incidente, con un messaggio facoltativo. Tutte le persone che chiama, anche quelle di una policy, vengono chiamate finché una di loro non risponde o l'incidente non viene risolto. |
| **Edit Custom Fields** | Imposta i campi personalizzati dell'incidente, ognuno compilato con ciò che l'incidente contiene. Un campo lasciato vuoto viene svuotato. |

`/oneuptime incident 42` mostra l'incidente 42, con questi pulsanti e il suo menu, in un messaggio che vedi solo tu. Scrivi il numero come lo mostra OneUptime: `42`, `#42` o `INC-42`. Nel canale proprio di un incidente, `/oneuptime incident` da solo mostra quell'incidente.

- **Chi può usarli.** Le persone che possono fare la stessa modifica in OneUptime. **Change Severity** e **Edit Custom Fields** richiedono il permesso di modificare l'incidente: **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore degli incidenti** e **Membro degli incidenti**, oppure **Edit Incident** in un ruolo personalizzato. **Assign Role** richiede **Create Incident Member**, e **Edit Incident Member** per passare un ruolo per una sola persona. **Page Someone** richiede ciò che richiede **Execute On-Call Policy**. A chiunque altro viene detto perché, e non si apre nessun modulo.
- **Cosa offrono i moduli.** Ciò che puoi leggere nel progetto. Un campo personalizzato copiato dal monitor dell'incidente resta fuori, perché verrebbe copiato di nuovo, e un modulo contiene 40 campi: modifica gli altri in OneUptime.
- **Cosa succede.** Il modulo si chiude, e la modifica viene fatta a tuo nome, come in OneUptime: il feed dell'incidente, e con esso i canali dell'incidente, dicono cosa è cambiato, ogni campo personalizzato con il suo nuovo valore. Un valore che non va bene per il suo campo, come del testo per un numero, viene indicato sotto il campo, e il modulo resta aperto. **Page Someone** dice chi è stato chiamato, o perché nessuno; un incidente già risolto non chiama nessuno.
- **Messaggi pubblicati prima del menu.** Mantengono il loro pulsante **Execute On-Call Policy**, che continua a funzionare: **Page Someone** chiama anche una policy di reperibilità. Avvisi ed episodi mantengono il loro.

## Agire su incidenti, avvisi ed eventi da Slack

Anche i pulsanti dei messaggi Slack di OneUptime agiscono a tuo nome: come l'account OneUptime a cui è collegato il tuo account Slack, con i permessi di quell'account nel progetto. **Acknowledge**, **Resolve**, **Change State**, **Add Note** ed **Execute On-Call Policy** su un incidente, un avviso o un episodio, e **Mark as Ongoing**, **Mark as Complete**, **Change State** e **Add Note** su un evento di manutenzione, fanno ciascuno la modifica che la stessa azione fa in OneUptime, e lì viene attribuita a te: la cronologia degli stati e il feed del record mostrano che hai cambiato il suo stato, e la nota è tua. Una nota salvata da un messaggio con una reazione emoji viene pubblicata allo stesso modo.

- **Chi può usarli.** Le persone che possono fare la stessa modifica in OneUptime. Riconoscere, risolvere o cambiare lo stato di un incidente richiede il permesso di cambiarne lo stato: **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore degli incidenti** e **Membro degli incidenti**, oppure **Create Incident State Timeline** in un ruolo personalizzato. Un avviso, un episodio o un evento di manutenzione richiede lo stesso permesso per il proprio tipo (**Create Alert State Timeline**, per esempio), e una nota richiede il permesso di pubblicare quel tipo di nota. A chiunque altro viene detto, e non cambia nulla.
- **Quali record.** Quelli che puoi leggere, come in OneUptime: con un ruolo limitato ad alcune etichette, gli incidenti, gli avvisi, gli episodi e gli eventi che le portano. Un pulsante su qualsiasi altro record dice perché, e non cambia nulla: su un incidente che il tuo ruolo non raggiunge, "your access in this project does not include this incident. Ask a Project Admin for access to it."; su un incidente privato di cui non sei proprietario, "this incident is private, so only its owners, Project Owners and Project Admins can see it. Ask one of them to add you as an owner."; e su uno eliminato nel frattempo, "the incident was not found. It may have been deleted." Su OneUptime Cloud, una modifica che il piano del progetto non include viene rifiutata indicando il piano che richiede.
- **Cosa offre Change State.** Gli stati che puoi leggere e in cui il record può passare dopo, nell'ordine del progetto: nessuno precedente allo stato in cui si trova, per un episodio come per un incidente, un avviso o un evento di manutenzione, poiché un cambio di stato non fa mai risalire un record nel suo elenco (vedi [L'ordine è un vincolo reale](/docs/incidents/states-and-severities#lordine-è-un-vincolo-reale-non-una-preferenza-di-visualizzazione)). Uno stato [riservato ad alcune etichette](/docs/incidents/states-and-severities#limitare-uno-stato-ad-alcuni-incidenti) viene omesso quando il record non ne ha nessuna. Se non puoi leggerne nessuno, ti viene detto "No incident states are available to you in this project. Ask a Project Admin for access to them."; quando il record è nell'ultimo stato che può raggiungere, ti viene detto "There is no later state to move this incident to." Nessuno dei due apre un modulo vuoto.
- **Add Note su un incidente o episodio privato.** Un incidente o episodio privato non accetta note pubbliche, quindi il suo modulo non chiede il tipo di nota e aggiunge una nota privata. Anche un modulo aperto prima che diventasse privato aggiunge una nota privata, e lo dice. Vedi [Gli incidenti privati accettano solo note private](/docs/incidents/notes-owners-and-feed#gli-incidenti-privati-accettano-solo-note-private).
- **Dove ricevi la risposta.** Sotto il messaggio con il pulsante, in un messaggio che vedi solo tu; in un messaggio diretto solo se Slack lo rifiuta. Un pulsante premuto troppo tardi dice chi è arrivato prima, e quando, per esempio "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **Se il tuo account Slack non è collegato.** La risposta ti chiede di collegarlo, con un pulsante **Connect Slack account**. Il pulsante apre le tue impostazioni Slack in OneUptime e collega il tuo account in un solo passaggio, dopo che hai effettuato l'accesso a OneUptime se serve. Poi OneUptime completa ciò che hai premuto, a tuo nome, e risponde sotto lo stesso messaggio; per un pulsante che apre un modulo, o un comando, ti chiede di premerlo o di eseguirlo di nuovo. Il pulsante funziona una volta, per 30 minuti, e solo per l'account Slack che lo ha premuto: con l'accesso a Slack di un'altra persona, non collega nulla.

## Approvare una correzione proposta da OneUptime AI

Una correzione che OneUptime AI propone per l'approvazione viene pubblicata nei canali dell'incidente o dell'avviso con le sue modifiche e tre pulsanti. **Review and approve** apre tutto ciò che la correzione esegue, con **Approve and run**, che esegue esattamente quello, a tuo nome. **Dismiss** rifiuta la correzione, e **View in OneUptime** apre l'incidente o l'avviso. Agiscono a tuo nome, come ogni pulsante dei messaggi Slack di OneUptime: l'approvazione richiede il permesso di approvare correzioni nel progetto e, per una correzione su un cluster o una risorsa, di modificarli. Una correzione che è cambiata dopo la pubblicazione del suo messaggio viene rifiutata, e non viene eseguito nulla. Vedi [Approvare o rifiutare una correzione da Slack o Microsoft Teams](/docs/ai/ai-sre#approvare-o-rifiutare-una-correzione-da-slack-o-microsoft-teams).

## Approvare una nota pubblica

Quando le note pubbliche del progetto richiedono approvazione e attivi Slack per **Approvazione delle note pubbliche** nelle impostazioni delle notifiche, ogni nota pubblica che attende un passaggio che approvi arriva nei tuoi messaggi diretti con OneUptime: chi l'ha inviata, il passaggio che attende, la nota e tre pulsanti. **Approve** la approva per quel passaggio; all'ultimo passaggio si chiama **Approve and publish** e la nota viene pubblicata subito. **Reject** apre un modulo che chiede **Why are you rejecting it?**: il motivo è obbligatorio e l'autore della nota lo vede. **View in OneUptime** apre la nota. I pulsanti agiscono come te, con le stesse regole di OneUptime: devi essere indicato nel passaggio, direttamente o tramite un team, e non puoi decidere su una nota che hai inviato né approvare due passaggi della stessa nota. Ricevi la risposta in un messaggio che vedi solo tu. Un clic dopo che qualcun altro ha deciso, o dopo che la nota o i suoi passaggi sono cambiati, non decide nulla e dice che cosa è successo. Una volta decisa la nota, il messaggio di ogni approvatore che la riguarda, compreso il tuo, cambia per dire che cosa è successo: approvata per il suo passaggio e chi attende ora, pubblicata, rifiutata, modificata o inviata di nuovo per l'approvazione, pubblicata senza approvazione, o eliminata. Mantiene **View in OneUptime**, e **Approve** e **Reject** spariscono. Se il tuo account Slack non è collegato, la risposta ti chiede di collegarlo e OneUptime approva la nota per te appena lo hai fatto; per **Reject**, premilo di nuovo. Quando i passaggi di approvazione cambiano mentre una nota attende, anche il vostro messaggio che la riguarda cambia se la nota non attende più il vostro passaggio o non venite più interpellati, e le persone che attende ora ricevono un messaggio proprio. Vedi [Approvazione delle note pubbliche](/docs/incidents/notes-owners-and-feed#approvazione-delle-note-pubbliche).

## Scollegare

- **Disconnetti** scollega solo il tuo account Slack, e rimuove con esso il tuo metodo di notifica Slack.
- **Disinstalla OneUptime da Slack**, in **Impostazioni del progetto** > **Area di lavoro** > **Slack**, scollega il progetto. OneUptime smette di pubblicare in Slack, e i menu **Area di lavoro** smettono di elencarlo. Le regole di notifica e i riepiloghi vengono conservati per quando lo ricolleghi.
- Quando un amministratore di Slack disinstalla OneUptime dall'area di lavoro o ne revoca l'accesso, in OneUptime non viene scollegato nulla. La scheda Slack del progetto dice subito **Non funziona**, e i Proprietari del progetto e gli Amministratori del progetto ricevono un'email. Premi **Collega di nuovo** sulla scheda per installarlo di nuovo: le regole di notifica e i riepiloghi vengono conservati.

> [!WARNING]
> Disinstallare scollega anche l'account Slack di ogni membro del progetto, e rimuove i metodi di notifica Slack e i passaggi di «Come contattarmi» che li usavano. Chi veniva chiamato in Slack viene chiamato sugli altri suoi metodi di notifica finché non aggiunge di nuovo Slack.

## I tuoi dati di Slack

OneUptime legge da Slack solo ciò che serve a queste funzioni, con le autorizzazioni che concedi quando lo installi:

- **Messaggi rivolti a OneUptime.** Un messaggio che lo menziona con @, uno che gli mandi in un messaggio diretto e le tue risposte in una conversazione con lui, insieme ai messaggi precedenti di quel thread o messaggio diretto, perché OneUptime AI possa rispondere. Slack gli invia anche gli altri messaggi dei canali in cui si trova; OneUptime non vi risponde e non li conserva.
- **Messaggi che salvi come note.** Un messaggio a cui reagisci con 📌 o 📢, o che fissi, nel canale di un incidente, di un avviso, di un episodio o di un evento di manutenzione, salvato come nota su quel record con il nome del suo autore.
- **Nomi di canali e persone.** I canali in cui può pubblicare, così puoi sceglierli, i nomi delle persone, per mostrare chi ha scritto o fatto qualcosa, e chi è nel canale di un record, letto quando la pagina del record lo mostra.
- **Indirizzi email.** L'indirizzo email che Slack ha per una persona, per abbinare il suo account Slack al suo account OneUptime quando non lo ha collegato: per chiamarla, per inserirla in un gruppo di utenti di reperibilità, per aggiungerla al canale di un record o per chiederle di collegarlo.
- **Gruppi di utenti.** I gruppi di utenti della tua area di lavoro, per sceglierne uno per una pianificazione di reperibilità, e le persone di uno che colleghi, per mantenerlo uguale a chi è reperibile.

Ciò che OneUptime ne conserva — il nome dell'area di lavoro, i suoi canali, gli account Slack che le persone collegano, le note e i gruppi di utenti — viene archiviato con il tuo progetto. L'[Informativa sulla privacy](https://oneuptime.com/legal/privacy) spiega come OneUptime tratta i tuoi dati.

## Risoluzione dei problemi

:::details Una regola non pubblica nulla
Controlla le condizioni della regola con **Testa la regola**: se la prova arriva, le condizioni della regola non corrispondevano all'evento. Se non arriva, **Test non riuscito** dice perché. Per un canale privato, invita prima l'app di OneUptime in Slack. Ogni messaggio che OneUptime pubblica, e ognuno che Slack ha rifiutato, è elencato in **Impostazioni del progetto** > **Notifiche** > **Log di notifica**, nella scheda **Area di lavoro**. Per un messaggio che Slack ha rifiutato, **Motivo** dice perché e cosa fare.
:::

:::details La scheda Slack o una regola dice Non funziona
La scheda Slack del progetto dice **Non funziona**, da quando e cosa ha risposto Slack, quando Slack rifiuta ogni messaggio che OneUptime pubblica per il progetto: l'app è stata disinstallata (`app_uninstalled`), il suo token è stato revocato (`token_revoked`) o l'area di lavoro è stata disattivata (`account_inactive`). I Proprietari del progetto e gli Amministratori del progetto ricevono un'email ogni volta che succede, e **Stato della configurazione** lo elenca. Premi **Collega di nuovo** sulla scheda: le regole di notifica vengono conservate e tornano a pubblicare non appena Slack è collegato.

Una regola il cui canale rifiuta i suoi messaggi dice **Non funziona** sulla sua scheda e in **Regole di notifica**, con il canale e cosa ha risposto Slack: `is_archived`, `channel_not_found` o `not_in_channel`, oppure `team_access_not_granted` per un'area di lavoro della tua organizzazione da cui OneUptime è stato rimosso. Ripristina il canale dall'archivio, invita di nuovo l'app OneUptime nel canale, oppure scegli un altro canale nella regola. Il prossimo messaggio pubblicato lì lo cancella, e lo stesso fa la modifica della regola. Se Slack è occupato (`ratelimited`, `service_unavailable`), non viene segnato nulla.
:::

:::details Manca qualcuno nel canale di una regola
La scheda della regola dice sotto **Poi** chi invita la regola. Ogni tipo di persona entra man mano che entra nel record: le persone allertate quando vengono allertate, il comandante dell'incidente quando viene assegnato, un proprietario quando viene aggiunto, e chi era già nel record quando il canale è stato creato. Chi OneUptime non trova in Slack, né dall'account che ha collegato né dal suo indirizzo email, non può essere aggiunto; OneUptime lo nomina nel canale, con un link per collegare il suo account. Per aggiungere qualcuno subito, premi **Aggiungi persone** nella scheda **Canale Slack** del record.
:::

:::details Tutti hanno lasciato un canale privato
Apri l'incidente, l'avviso, l'episodio o l'evento in OneUptime e premi **Entra nel canale** nella sua scheda **Canale Slack**, poi **Aggiungi persone** per riportare dentro gli altri. Serve il permesso di modificare il record, non un amministratore di Slack: l'app di OneUptime è ancora nel canale ed è lei ad aggiungerli. Se la scheda dice che OneUptime non vede il canale, il canale è stato eliminato o l'app ne è stata rimossa: qualcuno nel canale può aggiungere di nuovo l'app digitando `/invite @OneUptime`.
:::

:::details Slack non è stato collegato
Quando Slack ti riporta indietro senza un collegamento, la pagina da cui sei partito dice **Slack non è stato connesso**, e una frase dice perché: ti manca il permesso, il link è stato già usato o è scaduto, hai effettuato l'accesso a un altro workspace, oppure il server non è configurato per Slack. Vedi [La connessione non è stata completata](/docs/self-hosted/slack-integration#la-connessione-non-è-stata-completata) per ogni frase e cosa fare.
:::

:::details Un pulsante o un comando dice che il mio account Slack non è collegato
Premi **Connect Slack account** in quella risposta per collegarlo in un solo passaggio, oppure collegalo in **Impostazioni utente** > **Area di lavoro** > **Slack** con **Connect my account with Slack**. Se non sei più membro del progetto, OneUptime lo dice invece, e non agisce su nulla per te.
:::

:::details OneUptime non risponde a una risposta in un thread
Una risposta senza menzione riceve risposta solo nella tua conversazione con OneUptime AI: il thread sotto una domanda che gli hai fatto in un canale. In qualsiasi altro thread, come quello sotto il messaggio di un incidente, menziona OneUptime con @. Se il tuo account Slack non è collegato, OneUptime ti chiede di collegarlo una volta per conversazione, non a ogni messaggio: premi **Connect Slack account** in quel messaggio, oppure collegalo in **Impostazioni utente** > **Area di lavoro** > **Slack**. Vedi [Chiedere a OneUptime AI da Slack](#chiedere-a-oneuptime-ai-da-slack).
:::

:::details Le notifiche arrivano, ma pulsanti e comandi non fanno nulla
Su un server self-hosted, Slack deve poter raggiungere OneUptime per pulsanti, moduli e comandi; le notifiche richiedono solo l'accesso in uscita. Vedi [Accesso di rete per le installazioni self-hosted](/docs/self-hosted/slack-integration#accesso-di-rete-per-le-installazioni-self-hosted).
:::

## Passaggi successivi

:::cards
- [Microsoft Teams](/docs/workspace-connections/microsoft-teams): Le stesse notifiche e azioni in Microsoft Teams.
- [Videochiamate](/docs/workspace-connections/video-calls): Dai a ogni incidente una chiamata, pubblicata con i suoi aggiornamenti.
- [Integrazione Slack](/docs/self-hosted/slack-integration): Configurare l'app Slack su un server self-hosted.
- [Dichiarare un incidente](/docs/incidents/declaring-incidents): Tutti i modi in cui inizia un incidente, e cosa viene eseguito allora.
:::
