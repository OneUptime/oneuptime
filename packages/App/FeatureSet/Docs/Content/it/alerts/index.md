# Panoramica degli avvisi

Un avviso segnala al vostro team un problema da esaminare prima che gli utenti se ne accorgano: un disco che si sta riempiendo, un certificato in scadenza, un tasso di errori che cresce piano piano. Può chiamare chi è reperibile e notificare i suoi proprietari, ma non compare mai su una pagina di stato e non avvisa mai i vostri iscritti. Questa pagina spiega da dove arrivano gli avvisi, dove si trovano nella dashboard e come il vostro team li gestisce. Non siete sicuri se un problema sia un avviso o un incidente? [Quale usare?](/docs/introduction/which-one#incidente-avviso-o-un-altro-tipo-di-problema) li mette a confronto.

:::cards
- [Avvisi e incidenti](#avvisi-e-incidenti): Che cosa dovrebbe essere un problema, e come i due si collegano.
- [Da dove arrivano gli avvisi](#da-dove-arrivano-gli-avvisi): Monitor, SLO, chat, Chiedi all'IA, l'API o a mano.
- [Creare un avviso a mano](#creare-un-avviso-a-mano): Due passaggi nella dashboard.
- [Rispondere a un avviso](#rispondere-a-un-avviso): Riconoscerlo, risolverlo o dichiarare un incidente.
:::

## Come funziona

La maggior parte degli avvisi viene sollevata da un monitor i cui criteri corrispondono. Alcuni arrivano da uno SLO che consuma il suo budget di errori, da una regola di sicurezza, da una chiamata inviata da Slack o Microsoft Teams, da Chiedi all'IA, o da una persona. Comunque arrivi, un avviso è sempre lo stesso record, e su di esso girano le stesse regole.

```mermaid title="Da un segnale alle persone che lo gestiscono"
flowchart TB
    sources["Monitor, SLO, chat,<br/>l'API o una persona"] --> alert["Nuovo avviso"]
    alert --> rules["Si applicano le regole"]
    rules --> people["Reperibile chiamato,<br/>proprietari avvisati"]
    rules --> episode["Raggruppato in<br/>un episodio"]
```

- **Le regole lo modellano.** Le regole di privacy, del proprietario, delle etichette e di reperibilità girano nel momento in cui un avviso viene creato, e le regole di runbook avviano le procedure corrispondenti. Vedere [Regole e impostazioni degli avvisi](/docs/alerts/settings).
- **Le policy di reperibilità chiamano le persone.** Le policy che l'avviso indica, più quelle aggiunte dalle sue regole di reperibilità, chiamano le loro persone finché qualcuno non riconosce l'avviso.
- **Gli episodi raggruppano il rumore.** Una regola di raggruppamento mette gli avvisi correlati in un episodio, così venti avvisi di un disservizio diventano una sola cosa da gestire. Vedere [Episodi di avvisi e regole di raggruppamento](/docs/alerts/episodes).

## Avvisi e incidenti

Entrambi registrano un problema, ed entrambi possono chiamare chi è reperibile. Ciò che cambia è chi viene colpito dal problema.

|                                  | Avviso                                                 | Incidente                                         |
| -------------------------------- | ------------------------------------------------------ | ------------------------------------------------- |
| **Che cos'è**                    | Un problema che il vostro team deve esaminare prima che gli utenti ne risentano | Un problema che colpisce i vostri utenti, come un disservizio |
| **Sulle pagine di stato**        | Mai                                                    | Può comparire, e avvisa gli iscritti              |
| **Note**                         | Note private, solo per chi può vedere l'avviso                  | Note pubbliche per i clienti, e note private      |
| **Stati iniziali**               | **Identificato**, **Riconosciuto**, **Risolto**          | **Identificato**, **Riconosciuto**, **Risolto**     |
| **Gravità iniziali**             | **Alto**, **Basso**                                      | Critical Incident, Major Incident, Minor Incident |
| **Numeri in un nuovo progetto**  | `ALT-42`, e `AE-42` per gli episodi                    | `INC-42`, e `IE-42` per gli episodi               |

Sollevate un avviso quando il vostro team deve guardare prima che qualcuno all'esterno noti qualcosa, e dichiarate un incidente quando gli utenti ne risentono. Se un avviso si rivela parte di un disservizio, dichiarate un incidente a partire da esso, o collegatelo all'incidente che lo spiega: vedere [Avvisi collegati](/docs/incidents/linked-alerts).

## Da dove arrivano gli avvisi

- **I criteri di un monitor.** Nelle **Azioni** di un criterio, attivate **Quando i filtri corrispondono, crea un avviso.** e compilate l'avviso che crea: **Titolo dell'avviso** e **Gravità**, poi, ciascuno compresso, **Descrizione**, **Proprietà ed etichette**, **Reperibilità** e **Altri campi**, che contiene **Risoluzione automatica dell'avviso**, **Avviso privato** e **Note di rimedio**. Un criterio mantiene un solo avviso aperto alla volta, uno per serie su un monitor che raggruppa per un campo, e **Risoluzione automatica dell'avviso** lo risolve quando il criterio smette di corrispondere. Vedere [Creare un monitor](/docs/monitor/create-monitor) e [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating).
- **A mano.** Fate clic su **Crea avviso** nell'elenco degli avvisi, o nella scheda **Avvisi** di un monitor, di un host, di un dispositivo di rete o di un'altra risorsa, che sceglie quella risorsa per voi. Vedere [Creare un avviso a mano](#creare-un-avviso-a-mano).
- **Chiedi all'IA.** In [Chiedi all'IA](/docs/ai/ask-ai), chiedete un avviso: lo crea a vostro nome, collegato alla risorsa dalla cui pagina avete chiesto, come quella di un host. Per registrare un problema di cui qualcuno si sta già occupando, o che è già finito, chiedetelo già riconosciuto o risolto: parte da quello stato e non chiama nessuno. Vedere [Creato già riconosciuto o risolto](#creato-già-riconosciuto-o-risolto).
- **Il tasso di consumo di uno SLO.** Una regola sul tasso di consumo può creare un avviso quando uno SLO spende il suo budget di errori troppo in fretta. Vedere [Avvisi e incidenti di tasso di consumo](/docs/slo/burn-rate-alerts).
- **Siti di rete ed eventi di sicurezza.** Un sito di rete impostato per avvisare quando non è in salute apre un avviso quando il suo riepilogo smette di essere operativo, e anche le vostre regole di rilevamento degli eventi di sicurezza aprono avvisi. Vedere [Siti di rete (riepilogo dello stato e uptime)](/docs/monitor/network-sites) e [Eventi di sicurezza (SIEM)](/docs/telemetry/security-events).
- **Una chiamata.** `/oneuptime page` in Slack o Microsoft Teams, ovunque tranne nel canale proprio di un incidente o di un avviso, apre un avviso il cui titolo è il vostro messaggio, e chiama le persone che indicate. I blocchi di chiamata di un flusso di lavoro fanno lo stesso con il titolo e il messaggio che fornite loro. Vedere [Chiamare qualcuno da Slack](/docs/workspace-connections/slack#chiamare-qualcuno-da-slack) e [Paging](/docs/workflows/components#paging).
- **L'API, Terraform e i flussi di lavoro.** Gli avvisi sono una risorsa come le altre: `/api/alert`, la risorsa Terraform `oneuptime_alert` e il passaggio **Crea: Avviso (un record)** di un flusso di lavoro.

## Dove si trovano gli avvisi nella dashboard

Aprite **Avvisi** dal menu **Prodotti** nella barra superiore. L'elenco degli avvisi si trova in `/dashboard/{projectId}/alerts`, e il suo menu laterale raccoglie tutto ciò che riguarda gli avvisi:

| Sezione            | Che cosa ci fate                                                                                                          |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------- |
| **Avvisi**         | **Tutti gli avvisi** e **Avvisi attivi**, il cui badge rosso conta gli avvisi non ancora risolti.                          |
| **Episodi** | **Tutti gli episodi** e **Episodi attivi**: avvisi correlati, raggruppati in un unico problema su cui lavorare. |
| **IA**             | **Insight**, **Attività** e **Impostazioni**: che cosa OneUptime AI ha imparato dai vostri avvisi, tutto ciò che ha fatto e che cosa può fare. |
| **Area di lavoro** | **Slack**, **Microsoft Teams**, **Mattermost** e **Matrix**, a seconda di ciò che il progetto ha collegato, o **Collega un'area di lavoro** quando non ne ha nessuno. |
| **Regole** | **Tutte le regole**, **Regole di raggruppamento**, **Regole di reperibilità**, **Regole degli incidenti**, **Regole del proprietario**, **Regole di runbook**, **Regole di privacy**, **Regole etichette**, **Regole dei promemoria**, **Log di audit**. |
| **Impostazioni** | **Stati e gravità**, **Modelli e campi**, **Numerazione**, **Conservazione dei dati**. |

**Avvisi** ed **Episodi** sono aperte; **IA**, **Area di lavoro**, **Regole**, **Impostazioni** e **Sviluppatori** partono compresse, e una sezione si apre da sola quando siete su una delle sue pagine. La configurazione degli avvisi sta qui, non nelle **Impostazioni del progetto**.

L'elenco mostra **Numero dell'avviso**, **Titolo**, **Stato**, **Gravità**, **Riconosciuto da** (chi l'ha fatto, con l'ora sotto il puntatore), **Risorse interessate** (l'infrastruttura o i servizi collegati, oppure il monitor dell'avviso se non ce ne sono), **Creato**, **Risolto** (il momento della risoluzione; la colonna resta nascosta finché non la attivi in **Colonne**, nel menu **⋯** dell'elenco), **Durata**, **Episodio**, **Etichette** e **Proprietari**. Selezionate gli avvisi per agire su più avvisi alla volta: **Riconosci**, **Risolvi**, **Cambia stato**, **Cambia gravità**, **Assegna a me**, **Aggiungi proprietario**, **Rimuovi proprietario**, **Aggiungi etichette**, **Rimuovi etichette**, **Collega a incidente**, **Dichiara incidente** o eliminarli.

Il menu **⋯** in fondo alla riga di ogni avviso fa lo stesso per quel solo avviso: **Riconosci** e **Risolvi** finché l'avviso può fare quel passo, **Cambia stato**, **Cambia gravità**, **Assegna a me** finché non ne siete proprietari e **Aggiungi proprietario** per affidarlo a qualcun altro.

## Creare un avviso a mano

:::steps
### Aprire il modulo

Andate in **Avvisi → Tutti gli avvisi** e fate clic su **Crea avviso**. Il modulo **Crea nuovo avviso** si apre sul primo passaggio, **Dettagli dell'avviso**.

### Descrivere l'avviso

Compilate il **Titolo** e scegliete una **Gravità avviso**; entrambi sono obbligatori. Aggiungete una **Descrizione** se aiuta. In **Altri campi**, compresso, potete scegliere uno **Stato iniziale**, aggiungere **Etichette** o attivare **Avviso privato**. Lì trovate anche **Proprietari**: diventate comunque proprietari dell'avviso che create, e ogni team di cui siete membri è a un clic sotto il selettore. Un amministratore principale, che gestisce l'intera installazione, è l'unica eccezione: non diventa proprietario di ciò che crea.

### Scegliere che cosa riguarda e chi viene chiamato

Fate clic su **Avanti** per arrivare a **Risorse e reperibilità**. Scegliete il **Monitor** a cui si riferisce e, in **Altre risorse interessate**, qualsiasi altra risorsa coinvolta, come host, dispositivi di rete, cluster Kubernetes o servizi. In **Policy di reperibilità**, scegliete le policy da eseguire quando l'avviso viene creato.

### Crearlo

Fate clic su **Avanti** per controllare il riepilogo, poi su **Crea avviso**. Si apre la pagina dell'avviso, e le regole iniziano a girare. Nel riepilogo, la riga **Proprietari** elenca ogni regola del proprietario che aggiungerà qualcuno, e chi: vedete [Chi ne sarà proprietario](/docs/incidents/declaring-incidents#chi-ne-sarà-proprietario).
:::

Lasciate vuoto **Stato iniziale** e l'avviso parte da dove parte ogni nuovo avviso: dal vostro stato di creazione, **Identificato** in un nuovo progetto. Scegliere uno stato successivo registra un avviso di cui qualcuno si sta già occupando, o che è già concluso; vedere [Creato già riconosciuto o risolto](#creato-già-riconosciuto-o-risolto).

## Che cosa succede quando viene creato un avviso

Nel momento in cui un avviso viene creato, OneUptime esegue questi passaggi, in quest'ordine:

1. **Riceve un numero e uno stato.** Il numero dell'avviso viene da un contatore per progetto ed è mostrato con il vostro prefisso (`ALT-42`). L'avviso parte dal vostro stato di creazione, a meno che il modulo, l'API, un flusso di lavoro o Chiedi all'IA non ne abbia scelto un altro.
2. **Le regole di privacy girano per prime**, così tutto ciò che viene dopo sa se l'avviso è privato.
3. **Vengono aggiunti proprietari ed etichette**: quelli indicati dai criteri del monitor o dalla richiesta, poi quelli delle regole del proprietario e delle etichette che corrispondono.
4. **Le regole di reperibilità aggiungono le loro policy**, poi le regole di runbook avviano i runbook corrispondenti.
5. **Le regole di raggruppamento lo mettono in un episodio**, quando una corrisponde. Vedere [Episodi di avvisi e regole di raggruppamento](/docs/alerts/episodes).
6. **Le policy di reperibilità vengono eseguite.** Ogni policy dell'avviso chiama le sue persone in parallelo; se una fallisce, le altre non si fermano. Poi la prima regola degli incidenti che corrisponde dichiara un incidente dall'avviso, subito o allo scadere della sua attesa.
7. **Il feed e i vostri strumenti di chat lo vengono a sapere.** Una voce **Avviso creato** viene scritta in **Feed dell'avviso** come prima voce, e i canali indicati dalle vostre regole di Slack e Microsoft Teams vengono informati; una regola può creare un canale per l'avviso. Le regole vedono i proprietari e le etichette con cui l'avviso è stato creato, così anche una regola che chiede chi è il proprietario di un avviso, o come è etichettato, lo pubblica. Ciò che è stato detto sull'avviso nel frattempo, come i proprietari appena aggiunti e chi è stato chiamato, segue **Avviso creato** in quei canali. Le chiamate di reperibilità non aspettano mai Slack o Microsoft Teams: quando sono lenti, solo questi messaggi arrivano in ritardo, e un canale creato per l'avviso aggiunge le persone già chiamate quando la sua regola aggiunge i reperibili.
8. **I promemoria vengono pianificati**, quando corrisponde una regola di promemoria, e **OneUptime AI** indaga sull'avviso quando **Indaga sui nuovi avvisi** è attivo in **Avvisi → IA → Impostazioni**, e lo corregge quando **Correggi automaticamente i nuovi avvisi** è attivo. Vedere [AI SRE](/docs/ai/ai-sre).

Un job in background informa i proprietari dell'avviso circa un minuto dopo la sua creazione, tutti quelli che ha a quel punto, e il trigger del flusso di lavoro **Alla creazione: Avviso** avvia ogni flusso di lavoro costruito su di esso.

I passaggi da 1 a 6 vengono eseguiti subito, sul server che ha ricevuto la creazione. I passaggi 7 e 8 vengono eseguiti in un job in background, e ogni worker esegue un numero fisso di questi job alla volta (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 per impostazione predefinita). In una tempesta di avvisi aspettano il loro turno in coda, e un progetto con meno avvisi nuovi passa per primo. Un avviso risolto prima che il suo job venga eseguito non riceve un canale proprio; il suo messaggio **Avviso creato** arriva comunque ai canali indicati dalle vostre regole. Se quel server si ferma prima che le chiamate siano finite, il job subentra circa un minuto dopo. Esegue ogni passo non terminato, e niente viene eseguito due volte: una policy che ha già chiamato non chiama di nuovo.

Per rendere persone e team proprietari dell'avviso fin dalla sua creazione, così che questa notifica arrivi a loro e non ai Proprietari del progetto, passateli con la creazione: tramite l'API, inviate i loro id in `miscDataProps`, come `{ "ownerUsers": ["<user id>"], "ownerTeams": ["<team id>"] }`, con `POST /api/alert`; in un flusso di lavoro, sceglieteli in **Utenti proprietari** e **Team proprietari** di **Crea: Avviso (un record)**; tramite MCP, passate `ownerUsers` e `ownerTeams` a `create_alert`. Una richiesta il cui chiamante non può aggiungere quei proprietari viene rifiutata prima di salvare qualsiasi cosa. I proprietari che una richiesta separata aggiunge dopo la creazione ne vengono a sapere solo se vengono aggiunti entro quel minuto.

### Creato già riconosciuto o risolto

Un avviso che parte da uno stato successivo registra un problema di cui qualcuno si sta già occupando, quindi non viene trattato come una nuova emergenza:

- **Nel vostro stato riconosciuto o oltre**, non viene eseguita nessuna policy di reperibilità. L'avviso conserva le sue policy, e il suo feed spiega in una riga perché nessuno è stato chiamato. Può unirsi a un episodio aperto, ma non ne apre mai uno, perché chiamerebbe tramite le policy dell'episodio.
- **Nel vostro stato risolto o oltre**, l'avviso è concluso: non viene raggruppato in un episodio, nessun runbook, rimedio automatico o regola degli incidenti agisce su di esso, OneUptime AI non indaga su di esso e non viene creato alcun canale Slack o Microsoft Teams per esso.

Le sue regole, i suoi proprietari, il suo feed e il suo primo stato avvengono comunque in entrambi i casi. Gli incidenti seguono la stessa regola: vedere [Dichiarato già riconosciuto o risolto](/docs/incidents/declaring-incidents#dichiarato-già-riconosciuto-o-risolto).

## Rispondere a un avviso

Aprite l'avviso. La sua intestazione mostra il suo stato, la sua gravità, da quanto tempo dura, i suoi proprietari e il monitor e l'episodio a cui appartiene, con i pulsanti che servono al vostro prossimo passo:

- **Riconosci** dice che qualcuno se ne sta occupando. Impedisce alle policy di reperibilità dell'avviso di chiamare il livello successivo.
- **Risolvi** lo chiude. L'avviso lascia **Avvisi attivi**, e i suoi promemoria si fermano.
- **Segna come {{state}}** lo porta in uno stato vostro, come «In analisi». È il pulsante principale quando quello stato è il successivo nel vostro ordine; la freccia del pulsante principale elenca gli altri stati.
- **Dichiara incidente** apre un nuovo incidente precompilato dall'avviso, quando il problema si rivela tale da colpire gli utenti. Vedere [Avvisi collegati](/docs/incidents/linked-alerts).

Il passaggio a un altro stato chiede una conferma, con una nota privata facoltativa compressa sotto **Aggiungi una nota privata**. Risolverlo dalla sua intestazione comprime anche **Aggiungi la causa principale**: perché è successo, che diventa la causa principale dell'avviso e il riferimento con cui viene valutata l'indagine di OneUptime AI. Che cosa fa ogni stato è spiegato in [Stati e gravità degli avvisi](/docs/alerts/states-and-severities).

Mentre ci lavorate, annotate ciò che scoprite come **Note private**, compilate le sue pagine **Causa principale** e **Rimedio** e aggiungete **Proprietari**. Il menu **Azioni** di **Feed dell'avviso** esegue anche un runbook con **Esegui runbook**, o chiama altre persone con **Esegui policy di reperibilità**.

## Che cosa mostra ogni pagina di un avviso

| Sezione del menu laterale | Pagine                                                                                                      |
| ------------------------- | ----------------------------------------------------------------------------------------------------------- |
| **Panoramica** | **Panoramica** e **Cronologia stato** |
| **Indagine** | **Descrizione**, **Causa principale**, **Rimedio**, **Runbook**, **Incidenti collegati**, **Note private** |
| **Team** | **Esecuzioni di reperibilità** e **Proprietari**: chi è stato chiamato per l'avviso, e chi ne è proprietario |
| **Notifiche**              | **Log di notifica** e **Attività IA**: ogni messaggio inviato sull'avviso, e tutto ciò che l'IA ha fatto per esso |
| **Sviluppatori**          | **Terraform**, **Crossplane**, **API**, **CLI** e **Assistenti IA**: l'avviso gestito dal codice                            |
| **Avanzato** | **Campi personalizzati**, **Impostazioni**, **Log di audit**, **Elimina avviso** |

**Panoramica**, **Indagine** e **Team** sono aperte; le altre sezioni restano compresse finché non ci fate clic.

- **Panoramica** — la riga degli stati dell'intestazione mostra a che punto è l'avviso: sotto ogni stato che ha raggiunto, quando è successo, chi o che cosa ve l'ha portato e quanto dopo la creazione. La durata è accanto alla sua gravità, e sotto gli stati ci sono i suoi **Proprietari**, prima i team, e il suo episodio. La scheda **Cosa è successo** apre la pagina — la descrizione dell'avviso e la sua **Causa principale** — poi la scheda **OneUptime AI**, con **Chiedi a OneUptime AI** in fondo, e **Feed dell'avviso** registra tutto ciò che è successo all'avviso. Quando un monitor ha creato l'avviso, la sezione **Dettagli della valutazione**, sotto la sua causa principale, indica i filtri che hanno corrisposto e che cosa ha trovato ciascuno, e **Mostra dettagli** aggiunge un estratto della risposta e il controllo stesso. Vedere [Che cosa conserva un incidente o un avviso del controllo](/docs/monitor/criteria-and-statuses#che-cosa-conserva-un-incidente-o-un-avviso-del-controllo). Quando un monitor di metriche ha creato l'avviso, la sua scheda della telemetria traccia le metriche osservate dal monitor attorno all'inizio dell'avviso, con il valore con cui il monitor le confrontava disegnato come una linea e i momenti dell'avviso segnati: scegliete un altro intervallo di tempo, trascinate su un grafico per ingrandire, o cambiate e aggiungete metriche direttamente lì, e le sue altre schede seguono lo stesso intervallo. Quando l'ha creato un monitor di log, tracce o eccezioni, la scheda elenca ciò che la query del monitor ha trovato nella finestra che ha valutato: scegliete un altro intervallo attorno all'avviso, o uno vostro, e ogni scheda lo segue; trascinate sul grafico di volume per ingrandire, e **Reimposta** torna a ciò che il monitor ha visto. Accanto si trovano la scheda **Risorse interessate**, con il suo monitor per primo, la scheda **Dettagli dell'avviso** e le misurazioni dell'avviso.
- **Cronologia stato** — ogni stato in cui è stato l'avviso, quando e per quanto tempo. Vedere [La cronologia degli stati](/docs/alerts/states-and-severities#la-cronologia-degli-stati).
- **Descrizione**, **Causa principale**, **Rimedio** — tre pagine in Markdown. La pagina Causa principale traccia anche le metriche dietro l'avviso, come fa la scheda della telemetria della panoramica, così potete leggerle su qualsiasi intervallo attorno all'avviso mentre scrivete perché è scattato. Quando l'avviso non ha conservato un'istantanea di un controllo delle metriche (uno creato a mano su un monitor di metriche, per esempio), la pagina traccia le metriche di quel monitor come il monitor le legge ora, e lo dice.
- **Incidenti collegati** — gli incidenti di cui fa parte questo avviso, con **Collega incidente** e **Dichiara incidente**.
- **Impostazioni** — **Chi può vedere questo avviso**, con l'interruttore **Avviso privato**, e **Promemoria**, con **Invia promemoria**. Ogni interruttore salva nel momento in cui lo azionate.

## Avvisi privati

Un avviso privato è visibile solo ai suoi proprietari, cioè agli utenti proprietari e ai membri dei suoi team proprietari, e agli Amministratori del progetto e ai Proprietari del progetto. Nessun altro nel progetto può aprirlo.

Rendete privato un avviso con **Avviso privato** in **Altri campi** nel modulo di creazione o nei criteri di un monitor, con **Avvisi → Regole → Regole di privacy**, o in seguito nella sua pagina **Impostazioni**, che chiede **Rendere privato questo avviso?** prima di nascondere l'avviso. Se non siete nessuna di queste persone, perdete anche voi l'accesso.

Un episodio aperto da un avviso privato non è privato, quindi non mostra mai il titolo o la descrizione dell'avviso: dove il suo titolo o la sua descrizione li riporterebbero, compare «Private alert».

## Chi viene a sapere di un avviso

- **Chi è reperibile.** Le policy di reperibilità dell'avviso chiamano le loro persone, ciascuna nel modo impostato in **Impostazioni utente → Come contattarmi**, nella scheda **Avvisi**. Rispondere alla chiamata riconosce l'avviso, e le chiamate si fermano.
- **I suoi proprietari.** Per e-mail, a meno che non abbiano scelto altri canali in **Impostazioni utente → Impostazioni notifiche**, nella scheda **Avvisi**: **Avviso creato**, **Stato dell'avviso modificato** e **Promemoria avviso** sono attivi per impostazione predefinita, mentre **Nota dell'avviso pubblicata** e **Aggiunto come proprietario dell'avviso** restano disattivati finché qualcuno non li attiva. Un avviso senza proprietari notifica invece i Proprietari del progetto. Chi è già stato raggiunto dalla chiamata di reperibilità dell'avviso non riceve di nuovo la notifica della sua creazione. Se OneUptime si ferma mentre sta inviando una notifica, le persone a cui non era ancora arrivato la ricevono quando OneUptime torna, qualche minuto dopo, e nessuno la riceve due volte.
- **I vostri strumenti di chat.** **Avvisi → Area di lavoro** contiene le regole di Slack e Microsoft Teams che pubblicano avvisi ed episodi nei canali. Vedere [Slack](/docs/workspace-connections/slack) e [Microsoft Teams](/docs/workspace-connections/microsoft-teams).
- **Chi è stato avvisato.** La **Panoramica** di un avviso ha una scheda **Chi è stato avvisato**: chi OneUptime ha avvisato dell'avviso, con quale mezzo e cosa non è riuscito, man mano che accadeva, una riga per persona e canale, con ogni chiamata e notifica sotto **Mostra dettagli**. Si rilegge finché l'avviso è aperto e mostra solo ciò che puoi già leggere: le notifiche che non puoi aprire sono contate, mai nominate.

## Risoluzione dei problemi

:::details Nessuno è stato chiamato per un nuovo avviso
Aprite la pagina **Esecuzioni di reperibilità** dell'avviso. Se è vuota, l'avviso non aveva alcuna policy di reperibilità: non ne è stata scelta nessuna nel modulo o nei criteri del monitor, e nessuna regola di reperibilità gli corrispondeva. Se l'avviso è stato creato già riconosciuto o risolto, il suo feed dice che nessuno è stato chiamato, e perché.
:::

:::details Il monitor continua a fallire, ma non compare nessun nuovo avviso
Un criterio mantiene un solo avviso aperto alla volta. Finché quell'avviso non è risolto, il monitor non aggiunge nulla di nuovo per lo stesso criterio. Risolvetelo, o attivate **Risoluzione automatica dell'avviso** perché il monitor lo risolva quando il criterio smette di corrispondere.
:::

:::details Un collega può aprire un avviso che io non trovo
L'avviso è probabilmente privato. Chiedete a un Amministratore del progetto di aggiungervi come proprietario, o di disattivare **Avviso privato** nella pagina **Impostazioni** dell'avviso.
:::

## Passi successivi

:::cards
- [Stati e gravità degli avvisi](/docs/alerts/states-and-severities): Che cosa fanno il riconoscimento e la risoluzione, e come aggiungere i vostri stati.
- [Episodi di avvisi e regole di raggruppamento](/docs/alerts/episodes): Trasformate un'ondata di avvisi in una sola cosa da gestire.
- [Regole e impostazioni degli avvisi](/docs/alerts/settings): Chiamare, assegnare, etichettare e ricordare automaticamente.
- [Avvisi collegati](/docs/incidents/linked-alerts): Collegate gli avvisi all'incidente che li spiega.
:::
