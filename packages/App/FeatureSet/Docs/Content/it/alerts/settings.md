# Regole e impostazioni degli avvisi

La configurazione degli avvisi sta dentro **Avvisi**, non nelle **Impostazioni del progetto**: le regole che agiscono su ogni nuovo avviso e le impostazioni che danno forma a ogni avviso del progetto. Questa pagina è il riferimento per ciascuna di esse, e per ciò che gira da solo quando viene creato un avviso.

:::cards
- [Le regole che un nuovo avviso attraversa](#le-regole-che-un-nuovo-avviso-attraversa): In ordine, e che cosa fa ciascuna.
- [Regole di reperibilità](#regole-di-reperibilità): Chiamare le persone giuste senza scegliere una policy ogni volta.
- [Regole di promemoria](#regole-di-promemoria): Ricordare ai proprietari un avviso finché resta aperto.
- [Impostazioni](#impostazioni): Modelli di note, campi personalizzati, misurazioni, appartenenza agli episodi, numerazione e conservazione dei dati.
:::

## Dove si trovano le impostazioni degli avvisi

Aprite **Avvisi** dal menu **Prodotti** nella barra superiore. Le sezioni **Regole** e **Impostazioni** del suo menu laterale partono compresse, quindi espandetele prima. Ogni pagina qui vale per tutto il progetto, a indirizzi che iniziano con `/dashboard/{projectId}/alerts/settings/`.

| Pagina delle regole            | Che cosa fa                                                                                    |
| ------------------------------ | ---------------------------------------------------------------------------------------------- |
| **Regole di raggruppamento**   | Mette gli avvisi correlati negli episodi. Vedere [Episodi di avvisi e regole di raggruppamento](/docs/alerts/episodes). |
| **Regole di reperibilità**     | Esegue policy di reperibilità per gli avvisi e gli episodi corrispondenti.                     |
| **Regole degli incidenti** | Dichiara un incidente dagli avvisi corrispondenti, subito o quando un avviso resta irrisolto. |
| **Regole del proprietario**    | Aggiunge proprietari agli avvisi e agli episodi corrispondenti.                                |
| **Regole di runbook**          | Avvia runbook per gli avvisi corrispondenti.                                                   |
| **Regole di privacy**          | Rende privati gli avvisi e gli episodi corrispondenti.                                         |
| **Regole etichette**           | Aggiunge etichette agli avvisi e agli episodi corrispondenti.                                  |
| **Regole dei promemoria**             | Ricorda ai proprietari, a intervalli, un avviso finché è aperto.                               |

La sezione **Impostazioni** contiene **Stato avviso** e **Gravità avviso**, trattati in [Stati e gravità degli avvisi](/docs/alerts/states-and-severities), poi **Modelli di note**, **Campi personalizzati**, **Misurazioni**, **Appartenenza agli episodi**, **Numerazione** e **Conservazione dei dati**, trattati più sotto.

Altre due sezioni agiscono sugli avvisi. **Avvisi → IA → Impostazioni** decide che cosa fa OneUptime AI da solo: **Indaga sui nuovi avvisi**, attivo nei nuovi progetti, e **Correggi automaticamente i nuovi avvisi**, disattivato finché non lo attivate. Vedere [AI SRE](/docs/ai/ai-sre). **Avvisi → Area di lavoro** contiene le regole di Slack e Microsoft Teams che pubblicano avvisi ed episodi nei canali, e la sua scheda **Riepilogo**. Vedere [Slack](/docs/workspace-connections/slack).

## Le regole che un nuovo avviso attraversa

```mermaid title="Le regole che un nuovo avviso attraversa, in ordine"
flowchart TB
    subgraph shape["Chi lo vede e lo possiede"]
        direction LR
        privacy["Regole di<br/>privacy"] --> owner["Regole del<br/>proprietario"]
    end
    subgraph more["Che cosa riceve"]
        direction LR
        label["Regole<br/>etichette"] --> oncall["Regole di<br/>reperibilità"] --> grouping["Regole di<br/>raggruppamento"]
    end
    subgraph page["Che cosa avvia"]
        direction LR
        runbook["Regole di<br/>runbook"] --> execute["Partono<br/>le policy"]
    end
    subgraph follow["Dopo"]
        direction LR
        reminder["Regole di<br/>promemoria"]
    end
    shape --> more
    more --> page
    page --> follow
```

Le regole differiscono nel modo in cui si risolvono più corrispondenze:

- **Regole di raggruppamento**, **Regole degli incidenti** e **Regole dei promemoria** vengono controllate dall'alto verso il basso del loro elenco, e vince la prima corrispondenza. Trascinate una regola per cambiarne la posizione; una nuova regola va in fondo.
- **Regole di reperibilità**, **Regole del proprietario**, **Regole etichette**, **Regole di privacy** e **Regole di runbook** agiscono tutte quando corrispondono. Policy di reperibilità, proprietari ed etichette aggiunti da più regole vengono aggiunti una sola volta.

**Regole di reperibilità**, **Regole del proprietario**, **Regole etichette** e **Regole di privacy** hanno due schede: **Regole degli avvisi**, per gli avvisi, ed **Regole degli episodi**, che agiscono allo stesso modo su ogni nuovo episodio di avviso. Una nuova regola parte abilitata; disattivate **Abilitato** nel suo modulo di modifica per sospenderla, e l'elenco mostra un **Abilitato** verde o un **Disabilitato** grigio per ogni regola.

La maggior parte delle regole agisce sugli avvisi e sugli episodi creati dopo il salvataggio. Per applicare una regola del proprietario, delle etichette o di privacy a quelli che avete già, usate **Esegui ora**: vedere [Eseguire le regole sulle risorse esistenti](/docs/configuration/run-rules-now). Le regole di promemoria sono l'eccezione: salvarne una ricalcola ogni avviso aperto. Se ne cambiate solo il nome o la descrizione, i prossimi promemoria restano come sono.

### Condizioni

Le condizioni di una regola decidono su quali avvisi agisce, e si leggono come frasi: «Se **Titolo dell'avviso** contiene `database`», «E **Etichette del monitor** ha uno qualsiasi di *Production*». Una regola senza condizioni corrisponde a ogni avviso.

| Condizione                                                    | Confronta con                                                                                                  |
| ------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| **Monitor**, **Gravità degli avvisi**, **Etichette dell'avviso**, **Etichette del monitor** | **Ha uno qualsiasi di**, **Ha tutti i** o **Non ha nessuno di**, rispetto ai valori che scegliete.     |
| **Tipo di monitor**, nelle regole delle etichette, del proprietario, di privacy e di raggruppamento | **Uguale a** o **Diverso da**, rispetto al tipo che scegliete. |
| **Titolo dell'avviso**, **Descrizione dell'avviso**, **Nome del monitor**, **Descrizione del monitor** | **Contiene**, **Non contiene**, **Uguale a**, **Diverso da**, **Inizia con**, **Termina con**, senza distinguere maiuscole e minuscole, oppure **Corrisponde al pattern** e **Non corrisponde al pattern**, per un'espressione regolare o un carattere jolly `*`. |

Con due o più condizioni, scegliete **Soddisfa tutte**, dove ognuna deve valere, oppure **Soddisfa almeno una**, dove ne basta una. Le regole degli episodi corrispondono invece a gravità, etichette, titolo e descrizione di un episodio.

## Regole di reperibilità

**Avvisi → Regole → Regole di reperibilità** rende automatiche le chiamate. Ogni regola corrispondente aggiunge le sue policy al nuovo avviso, e l'avviso le esegue insieme alle policy che aveva già, ciascuna una volta.

:::steps
### Scegliere gli avvisi

Fate clic su **Crea: Regola di reperibilità degli avvisi**. In **Corrispondenza**, **Tutti gli avvisi**, da cui parte una nuova regola, corrisponde a ogni nuovo avviso. Per restringerla, scegliete **Solo gli avvisi che soddisfano le condizioni** e aggiungete le condizioni che un avviso deve soddisfare.

### Scegliere le policy

In **Policy di reperibilità**, scegliete le **Policy di reperibilità** che la regola attiva. Il suo **Nome** le segue, come «Chiama Platform on-call», finché non ne digitate uno vostro, e una **Descrizione** attende sotto **Altri campi**. Poi create la regola.
:::

Una gravità da sola non chiama nessuno: una regola di reperibilità che corrisponde su **Gravità degli avvisi** è il modo per impostare «chiamare il team del database per ogni avviso High». Per vedere che cosa è stato eseguito per un avviso, aprite la sua pagina **Esecuzioni di reperibilità**. Ogni persona viene poi raggiunta nel modo impostato in **Impostazioni utente → Come contattarmi**, nella scheda **Avvisi**; vedere [Regole di escalation](/docs/on-call/escalation-rules).

Una regola di reperibilità può anche verificare chi è il proprietario dell'avviso. **Proprietario dell'avviso** con **È uno tra** è vera quando una delle persone e dei team che scegli è tra i proprietari dell'avviso, e con **Non è nessuno tra** quando nessuno lo è. Contano solo le persone e i team aggiunti come proprietari: essere membro di un team proprietario non conta. I proprietari vengono spesso aggiunti dopo la creazione dell'avviso, a mano, da un flusso di lavoro o da Slack. Quando un proprietario viene aggiunto a un avviso non risolto o rimosso, le regole con una condizione **Proprietario dell'avviso** vengono verificate di nuovo: una regola a cui ora l'avviso corrisponde chiama le sue policy, una volta, e il feed dell'avviso spiega perché. **Quando va giù** confronta queste regole con i proprietari che avrà un avviso aperto da un monitor: le persone e i team indicati dai suoi criteri, i proprietari del dispositivo di rete che controlla e quelli che aggiungono le regole del proprietario.

Una regola chiama appena un avviso corrisponde. Perché attenda invece l'orario di lavoro, rispondete **Solo durante l'orario di lavoro** a **Quando deve chiamare questa regola?** sotto **Altri campi**. L'**Orario di lavoro** parte dal lunedì al venerdì, dalle 09:00 alle 17:00, nel vostro fuso orario: scegliete altri giorni, un'altra **Ora di inizio** o **Ora di fine**, o un altro **Fuso orario**, e una frase sotto la scelta dice cosa succederà. Nell'elenco, la regola mostra il suo orario sotto il nome. Un avviso che corrisponde fuori da quell'orario riceve un'esecuzione che attende e non chiama nessuno; quando inizia l'orario, la policy chiama con la sua prima regola di escalation ed esegue l'escalation come sempre. Se l'avviso viene riconosciuto o risolto prima, nessuno viene chiamato. Se l'avviso cambia mentre attende e ora corrisponde a una regola che chiama subito, per esempio perché ne è stata alzata la gravità, l'esecuzione inizia a chiamare in quel momento, e il feed dell'avviso dice perché. Due regole che attivano la stessa policy la attivano appena una delle due lo consente: una regola per le gravità più alte che chiama subito, accanto a una regola per il resto che attende l'orario di lavoro, tiene tranquille le notti.

L'orario di lavoro può anche escludere le festività di un team: scegliete un calendario delle festività in **Festività**, sotto l'orario (vedere [Pianificazioni di reperibilità](/docs/on-call/schedules)), e un avviso che corrisponde in una delle sue festività attende il giorno lavorativo successivo. Con un orario di lavoro dal lunedì al venerdì, dalle 08:00 alle 16:00, in Europe/Copenhagen e un calendario che contiene il 25 dicembre, per un avviso delle 17:00 di giovedì 24 dicembre le chiamate iniziano alle 08:00 di lunedì 28 dicembre. Nell'elenco, la regola dice sotto il nome che non chiama nelle festività. Tramite l'API, il calendario è il `workingHoursHolidayCalendarId` della regola.

L'orario di lavoro scritto con l'API, Terraform o il server MCP cade nei giorni che indica: i `startTime` e `endTime` di ogni fascia settimanale devono cadere nei suoi `startDay` e `endDay` nel `workingHoursTimezone` della regola, altrimenti la scrittura viene rifiutata con un `400` che indica la fascia e dà un orario nel giorno indicato da inviare. Un giorno omesso viene ricavato dal suo orario, e un nuovo `workingHoursTimezone` scritto senza l'orario lo mantiene sul suo orologio, come fa il modulo. L'aggiornamento di OneUptime ha spostato ogni fascia salvata i cui orari cadevano in un giorno diverso da quello che indicava, e in nessun fuso orario in quel giorno, nel giorno che indica alla stessa ora del giorno, e lo ha annotato nel feed di ogni policy di reperibilità che la regola attiva. Una fascia che un fuso orario poteva spiegare è stata lasciata com'è, così che la regola chiami come prima: la regola mostra **Orario di lavoro da verificare** sotto il nome, e il suo modulo dice come è stata salvata la fascia. Scegliete i giorni che intendete, poi salvate la regola.

Una regola chiama le persone delle sue policy perché rispondano: riconoscere la chiamata riconosce l'avviso. Per tenere informato un team mentre un altro risponde, rispondete **Osservatori** a **Chiama le persone di queste policy come** sotto **Altri campi**. La loro chiamata dice che sono osservatori, e riconoscerla dice solo che l'hanno vista: l'avviso non viene riconosciuto e la chiamata di nessun altro si ferma. La loro chiamata continua finché uno di loro risponde o l'avviso viene risolto, e nell'elenco la regola dice sotto il nome che chiama come osservatori. Una policy che una regola corrispondente chiama per rispondere e un'altra come osservatori chiama per rispondere.

Una regola può appartenere a dei team. **Team responsabili**, sotto **Altri campi**, la riserva ai team che scegli: solo i loro membri e gli Amministratori del progetto possono modificarla o eliminarla, e tutti gli altri che vedono le regole la vedono in sola lettura. Una regola che non appartiene a nessun team può essere modificata da chiunque possa modificare le regole di reperibilità, e anche le regole degli episodi possono appartenere a dei team. Vedi [Regole che appartengono a dei team](/docs/permissions/index#regole-che-appartengono-a-dei-team).

## Regole degli incidenti

**Avvisi → Regole → Regole degli incidenti** trasforma da sole gli avvisi in incidenti. La prima regola che corrisponde a un nuovo avviso, dall'alto verso il basso dell'elenco, ne dichiara un incidente, come farebbe **Dichiara incidente** sulla pagina dell'avviso, e vi collega l'avviso. L'incidente parte con i proprietari dell'avviso come suoi proprietari, che ne vengono informati una volta sola, dalla sua notifica **Incidente creato**.

:::steps
### Scegliere gli avvisi interessati

In **Corrispondenza**, **Tutti gli avvisi**, da cui parte una nuova regola, corrisponde a ogni nuovo avviso. Per restringerla, scegliete **Solo gli avvisi che soddisfano le condizioni** e aggiungete le condizioni che un avviso deve rispettare.

### Descrivere l'incidente

In **Incidente**, scegliete la **Gravità incidente**, oppure lasciatela vuota per dare a ogni incidente la gravità che corrisponde a quella del suo avviso. Impostate **Declare After (Minutes)** sopra 0 per dichiarare l'incidente solo se l'avviso è ancora irrisolto a quel punto. Il **Nome** della regola segue la gravità, come «Declare SEV1 incidents», finché non ne digitate uno vostro. Poi create la regola.
:::

L'incidente prende titolo, descrizione, monitor, risorse interessate ed etichette dell'avviso, ed è privato quando lo è l'avviso. Poi le sue regole vengono eseguite come per ogni nuovo incidente, quindi sono le sue regole di reperibilità a decidere chi viene chiamato. Un avviso che si risolve prima della fine dell'attesa non diventa mai un incidente, e un avviso già collegato a un incidente viene lasciato com'è. **Mostra nelle pagine di stato**, sotto **Altri campi**, decide se l'incidente compare nelle pagine di stato che elencano il suo monitor.

## Regole del proprietario e delle etichette

Le **Regole del proprietario** aggiungono utenti e team proprietari ai nuovi avvisi corrispondenti, e le **Regole etichette** aggiungono etichette. Crearne una richiede due passaggi: **Corrispondenza**, le condizioni, poi **Proprietari** o **Etichette**, ciò che la regola aggiunge. Il **Nome** della regola segue ciò che scegliete finché non ne scrivete uno vostro.

- **Una regola può ereditare.** Compressi sotto **Eredita proprietari** o **Eredita etichette**, sei interruttori trasmettono i proprietari o le etichette del monitor, degli host, dei cluster Kubernetes, degli host Docker, degli host Podman e dei servizi dell'avviso. Le regole degli episodi non hanno questi interruttori. La sezione **Eredita proprietari** di una regola dei proprietari termina con **Team del creatore**: dei team elencati lì, diventa proprietario anche ognuno di cui fa parte la persona che crea l'avviso.
- **Una nuova regola deve aggiungere qualcosa**: scegliete almeno un proprietario o un'etichetta, o attivate un interruttore. In una regola per proprietari di incidenti o avvisi basta anche un team in **Team del creatore**.
- **Notifica ai proprietari**, sotto **Altri campi** di una regola del proprietario, decide se le persone aggiunte vengono informate.

[Regole per etichette e proprietari](/docs/configuration/label-and-owner-rules) descrive il modulo passo per passo, per ogni tipo di risorsa.

## Regole di privacy e di runbook

Le **Regole di privacy** rendono privati i nuovi avvisi corrispondenti, prima che giri qualsiasi altra cosa: solo i loro proprietari e gli Amministratori del progetto e Proprietari del progetto possono vederli. Una regola ha due passaggi: **Corrispondenza**, gli avvisi che rende privati, poi **Nome**, già compilato come «Rendi privati gli avvisi». Vedere [Avvisi privati](/docs/alerts/index#avvisi-privati).

Le **Regole di runbook** avviano un runbook quando un nuovo avviso corrisponde, a meno che l'avviso non sia stato creato risolto. Vedere [Regole di runbook](/docs/runbooks/rules).

## Regole di promemoria

**Avvisi → Regole → Regole dei promemoria** ricorda un avviso ai suoi proprietari finché resta aperto. Ogni nuovo avviso riceve la prima regola che gli corrisponde, dall'alto verso il basso dell'elenco.

:::steps
### Scegliere gli avvisi da ricordare

Fate clic su **Crea: Alert Reminder Rule**. In **Corrispondenza**, lasciate selezionato **Tutti gli avvisi** per ricordare ogni avviso, oppure scegliete **Solo gli avvisi che soddisfano le condizioni** e poi le **Gravità degli avvisi** e le **Etichette** a cui si applica.

### Impostare l'intervallo

In **Promemoria**, impostate **Intervallo del promemoria (minuti)**, ogni quanto vengono ricordati i proprietari, e **Interrompi i promemoria quando**: **Risolto**, il valore predefinito, o **Riconosciuto**. Il suo **Nome** segue entrambi, per esempio «Promemoria ogni 30 minuti fino alla risoluzione», finché non ne digitate uno vostro. Poi create la regola.
:::

I proprietari ricevono ogni promemoria come **Promemoria avviso**, attivo via e-mail per impostazione predefinita. La regola di un avviso viene ricalcolata quando cambiano la sua gravità o le sue etichette. Per fermare i promemoria di un avviso, disattivate **Invia promemoria** nella sua pagina **Impostazioni**; il salvataggio avviene nel momento in cui lo azionate.

## Impostazioni

### Modelli di note

**Avvisi → Impostazioni → Modelli e campi → Modelli di note** contiene testo già pronto per le note private. La scheda **Modelli di nota privata per gli avvisi** li elenca; **Crea: Modello di nota per avvisi** chiede un **Nome del modello**, una **Descrizione del modello** e la **Nota**. Un modello viene proposto quando qualcuno scrive una nota privata su un avviso o un episodio, e quando ne riconosce o ne risolve uno, e il suo testo può essere modificato prima della pubblicazione. I modelli di nota degli avvisi sono testo semplice: a differenza dei modelli di nota degli incidenti, non compilano variabili.

### Campi personalizzati

**Avvisi → Impostazioni → Modelli e campi → Campi personalizzati** aggiunge i vostri campi a ogni avviso, come un livello del cliente o un riferimento a un ticket. Compilateli nella pagina **Campi personalizzati** di un avviso, o tramite l'API come `customFields`. Un campo può copiare il suo valore da un campo personalizzato del monitor invece di essere digitato: vedere [Campi copiati da un monitor](/docs/incidents/settings#campi-copiati-da-un-monitor), che funziona allo stesso modo per gli avvisi.

### Misurazioni

**Avvisi → Impostazioni → Modelli e campi → Misurazioni** misura quanto tempo richiedono le cose su ogni avviso. Scegliete **Tempo di riconoscimento** o **Tempo di risoluzione**, o due momenti vostri, come quando **L'avviso viene creato** e quando entra in uno stato che scegliete. Ogni misurazione è mostrata nella pagina dell'avviso e riportata nei grafici come `oneuptime.alert.measurement.<key>`. Vedere [Misurazioni](/docs/incidents/settings#misurazioni), che funziona allo stesso modo per gli avvisi.

La misurazione **Tempo di riconoscimento dopo la chiamata** conta da **Qualcuno viene chiamato per la prima volta**, quando una policy di reperibilità o una chiamata diretta ha chiamato per la prima volta qualcuno per l'avviso, anziché da quando è stato creato: a un avviso scattato di notte e per cui qualcuno viene chiamato al mattino la notte non viene addebitata. Un avviso per cui nessuno è stato chiamato non ha alcun valore. Vedere [Tempo di riconoscimento dopo la chiamata](/docs/incidents/settings#tempo-di-riconoscimento-dopo-la-chiamata).

### Appartenenza agli episodi

**Avvisi → Impostazioni → Modelli e campi → Appartenenza agli episodi** decide se un avviso può far parte di più di un episodio. Attivate **Un avviso può far parte di un solo episodio** e un avviso che fa parte di un episodio non viene aggiunto a nessun altro, né dalla dashboard né tramite l'API, un flusso di lavoro o una regola di raggruppamento, se prima non viene tolto da quell'episodio. È disattivato finché non lo attivate, e solo i Proprietari del progetto e gli Amministratori del progetto possono cambiarlo. Attivarlo non toglie nessun avviso da un episodio. Vedere [Un solo episodio per incidente](/docs/incidents/episodes#un-solo-episodio-per-incidente), che funziona allo stesso modo per gli avvisi.

### Numerazione

**Avvisi → Impostazioni → Numerazione** imposta il testo davanti ai numeri di avvisi ed episodi: `ALT-` e `AE-` in un nuovo progetto, o `#` senza prefisso. **Aggiorna** apre **Prefisso del numero dell'avviso** e **Prefisso del numero dell'episodio di avviso**, con un'anteprima mentre digitate. Solo gli avvisi e gli episodi creati in seguito ricevono il nuovo prefisso. Le regole per un prefisso sono in [Prefissi dei numeri](/docs/incidents/settings#prefissi-dei-numeri).

La scheda **Numero successivo** sotto imposta il numero che ricevono il prossimo avviso e il prossimo episodio, per proseguire i numeri di un altro strumento: **Aggiorna** apre **Numero successivo dell'avviso** e **Numero successivo dell'episodio di avviso**, ciascuno maggiore del più alto usato finora. Vedete [Numeri successivi](/docs/incidents/settings#numeri-successivi).

### Conservazione dei dati

**Avvisi → Impostazioni → Conservazione dei dati** elimina gli avvisi quando sono risolti da abbastanza tempo, come fa [Conservazione dei dati](/docs/incidents/settings#conservazione-dei-dati) per gli incidenti. La sua scheda **Avvisi risolti** chiede **Elimina dopo**, **Mai** finché non scegliete una durata, e chiede conferma prima di eliminare di più, con **Elimina gli avvisi vecchi**, dicendo quanti avvisi elimina ora. Un avviso se ne va con la sua cronologia, le sue note e i file allegati a esse, a meno che qualcos'altro non usi ancora un file. Un avviso resta finché non è risolto, finché fa parte di un episodio ancora aperto o risolto più di recente, e finché resta un incidente a cui è collegato. Solo i Proprietari del progetto e gli Amministratori del progetto possono modificarla; nell'API è `alertRetentionInDays` del progetto. Su un server self-hosted, un amministratore principale può sottoporre tutti i progetti a un limite e scegliere da dove partono i nuovi progetti: vedete [Un limite per tutto il server](/docs/incidents/settings#un-limite-per-tutto-il-server).

> [!NOTE]
> Su OneUptime Cloud, i modelli di note e i campi personalizzati richiedono il piano **Growth** o superiore.

## Flussi di lavoro

Ogni modello di avviso ha trigger e azioni dei flussi di lavoro che portano il suo nome: **Alla creazione: Avviso**, **All'aggiornamento: Avviso**, **Alla creazione o all'aggiornamento: Avviso** e **All'eliminazione: Avviso**, lo stesso per **Episodio di avvisi**, **Cronologia stati dell'avviso** e gli altri, e azioni come **Crea: Avviso (un record)** e **Aggiorna: Avviso (un record)**. Le definizioni dei campi personalizzati degli avvisi sono l'unica eccezione: non hanno trigger del flusso di lavoro. Vedere [Panoramica dei flussi di lavoro](/docs/workflows/index).

## Chi può modificarle

Regole, campi personalizzati e misurazioni richiedono un Proprietario del progetto o un Amministratore del progetto, o un ruolo personalizzato con il permesso specifico di quella regola. **Membro degli avvisi** lavora con avvisi ed episodi, le loro note, i proprietari e le cronologie degli stati, e con i modelli di note, e **Amministratore degli avvisi** gestisce anche gli stati e le gravità degli avvisi. Vedere [Utenti, team e autorizzazioni](/docs/permissions/index).

## Passi successivi

:::cards
- [Episodi di avvisi e regole di raggruppamento](/docs/alerts/episodes): Le regole di raggruppamento, nel dettaglio.
- [Regole di escalation](/docs/on-call/escalation-rules): Che cosa succede quando una regola di reperibilità esegue una policy.
- [Regole per etichette e proprietari](/docs/configuration/label-and-owner-rules): Il modulo delle regole, passo per passo.
- [AI SRE](/docs/ai/ai-sre): Indagare e correggere automaticamente i nuovi avvisi.
:::
