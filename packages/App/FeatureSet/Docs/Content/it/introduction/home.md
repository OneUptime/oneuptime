# Home page e scorciatoie

La home è la prima pagina che vedi in un progetto. Ti dice a colpo d'occhio se in questo momento qualcosa ha bisogno di te, e guida un nuovo progetto nella sua prima configurazione. Questa pagina spiega cosa mostra la home, come trovare qualsiasi prodotto, pagina o azione nella dashboard, e le scorciatoie da tastiera che ti risparmiano giri nei menu.

:::cards
- [Cosa mostra la home](#cosa-mostra-la-home): Se qualcosa non va, cosa ha bisogno di te, cosa contiene il progetto e tutti i prodotti.
- [Orientarsi](#orientarsi): Il menu Prodotti e le barre in cima a ogni pagina.
- [Cercare](#cercare-una-pagina-unimpostazione-o-unazione): Trovare qualsiasi pagina, impostazione o azione digitandone il nome.
- [Scorciatoie da tastiera](#scorciatoie-da-tastiera): Andare alla home, ai monitor o agli incidenti con due tasti.
:::

## Cosa mostra la home

Apri **Home** nella barra in alto, oppure premi `g` e poi `h` da qualsiasi punto. La home è la panoramica del tuo progetto, una sola pagina senza menu laterale. Dall'alto verso il basso, mostra:

1. Una casella di ricerca, con accanto **Dichiara incidente** e **Crea**.
2. Una fascia che dice se qualcosa non va, con cinque numeri che contano ciò che richiede attenzione.
3. **Benvenuto in OneUptime 👋**, un elenco per un nuovo progetto, finché non è completato, poi **Altro da configurare** finché resta qualcosa.
4. **Richiede attenzione**, ogni problema aperto in questo momento, per nome.
5. **Il tuo progetto**, di cosa è fatto il progetto, e **Prossime manutenzioni** quando ce n'è qualcuna in programma.
6. **Esplora OneUptime**, tutti i prodotti, una categoria alla volta.

Finché la checklist **Benvenuto in OneUptime 👋** di un nuovo progetto è visibile, occupa tutta la Home: la prima cosa che vedi è cosa fare per prima. Un incidente aperto, o qualsiasi altra cosa che richieda qualcuno, compare comunque sopra. Nascondi la checklist, o completala, e il resto della Home torna.

### Cercare e creare

La casella di ricerca apre la ricerca, come `Mod` + `K`: digita il nome di qualsiasi pagina, monitor, incidente, avviso, pagina di stato o policy di reperibilità. Vedi la sezione [Cercare](#cercare-una-pagina-unimpostazione-o-unazione). **Dichiara incidente** apre il modulo per dichiarare un incidente. **Crea** offre **Crea monitor**, **Pianifica manutenzione** e **Crea annuncio**. Ognuno viene mostrato solo a chi ha il permesso di usarlo.

### Il titolo

La fascia in alto dice a parole come vanno le cose. Decide la cosa più urgente tra quelle aperte, che dà alla fascia il suo colore:

| Quando | La home dice |
| --- | --- |
| C'è un incidente aperto | **C'è un impatto sui tuoi utenti**, in rosso |
| Nessun incidente è aperto, ma ci sono avvisi aperti, monitor non operativi o SLO a rischio | **Qualcosa richiede attenzione**, in ambra |
| Non c'è nessun problema e una manutenzione è in corso | **Manutenzione in corso** |
| I monitor sono attivi e non c'è nulla di aperto | **Tutti i sistemi sono operativi** |
| Il progetto non ha ancora monitor | **Non c'è ancora nulla sotto monitoraggio** |

Accanto, la home dice quando ha caricato il progetto l'ultima volta, e **Aggiorna** lo ricarica. La home segue anche ciò che conta mentre cambia: quando un incidente, un avviso, un monitor, un evento di manutenzione o uno SLO viene creato, modificato o eliminato, la riga, i numeri, **Richiede attenzione** e **Prossime manutenzioni** si aggiornano senza ricaricare: in pochi secondi dopo una modifica e, finché le modifiche continuano ad arrivare, con al massimo mezzo minuto di ritardo. Il numero di monitor e di SLO del progetto si aggiorna entro cinque minuti, e subito per il primo. Quando torni a una scheda della home dopo un minuto o più, si aggiorna da sola.

Finché non c'è ancora nulla sotto monitoraggio, la riga termina con il pulsante **Crea il tuo primo monitor**, che apre la configurazione guidata **Sapere quando il mio sito web o la mia API non funziona**, a meno che la checklist sotto offra già quel passaggio. Lo vede solo chi può creare monitor.

### I cinque numeri

Accanto al titolo, ogni numero conta qualcosa e apre l'elenco che c'è dietro, nel prodotto a cui appartiene. Un numero sopra lo zero è a colori, uno zero è grigio.

| Numero | Cosa conta | Apre |
| --- | --- | --- |
| **Incidenti attivi** | Gli incidenti non risolti | **Incidenti → Incidenti attivi** |
| **Avvisi attivi** | Gli avvisi non risolti | **Avvisi → Avvisi attivi** |
| **Monitor non operativi** | I monitor il cui stato non è operativo. I monitor archiviati, e quelli con il monitoraggio disattivato, non contano. | **Monitor → Non operativo** |
| **Manutenzione in corso** | Gli eventi di manutenzione in corso | **Manutenzione programmata → Eventi di manutenzione in corso** |
| **SLO a rischio** | Gli SLO attivi che sono a rischio o hanno esaurito il loro error budget | **SLOs** |

Finché un SLO è a rischio, **SLO a rischio** apre l'elenco **SLOs** filtrato su quegli SLO. Un progetto senza monitor vede **Nessun monitor ancora**, e uno senza SLO vede **Nessun SLO ancora**: un progetto vuoto non è un progetto sano. Questi due aprono allora gli elenchi **Monitor** e **SLOs**, dove ne crei uno.

### Filtrare la home per proprietario

Quando più team condividono un progetto, il chip **Proprietario** sopra il titolo limita la home al lavoro delle persone e dei team che scegli. È lo stesso chip degli elenchi di incidenti, avvisi, monitor, manutenzioni programmate e SLO, e funziona allo stesso modo: ciò che possiede uno di loro, ciò che non possiede nessuno di loro, ciò che non ha proprietari o ciò che ne ha almeno uno. La proprietà è diretta: gli elementi di un team sono quelli di cui il team è proprietario, non quelli di cui lo sono solo i suoi membri. **Io** e **I miei team** vengono per primi, come in ogni elenco: scegli **I miei team** per vedere ciò di cui sono proprietari i team di cui sei membro. Un link li conserva così come sono, quindi chi lo apre vede i propri.

Finché la home è filtrata, il titolo, i cinque numeri, **Richiede attenzione** e **Prossime manutenzioni** contano solo ciò che corrisponde, e la riga sotto il titolo lo dice. Continuano ad aggiornarsi quando qualcosa cambia, anche quando qualcuno aggiunge un proprietario a un incidente o a un avviso, o ne rimuove uno. Ogni numero e **Mostra tutti** aprono il loro elenco con lo stesso chip **Proprietario**, così l'elenco mostra ciò che la home ha contato. Quando nulla di aperto corrisponde, il titolo dice **Nulla di aperto corrisponde al filtro proprietario**. **Il tuo progetto** ed **Esplora OneUptime** restano quelli di tutto il progetto, come il numero di monitor e di SLO che distingue un progetto vuoto da uno in salute. I casi di sicurezza, le esecuzioni di playbook, i problemi dei dati, le eccezioni e gli insight IA non hanno proprietari, quindi **Richiede attenzione** li lascia fuori finché la home è filtrata, e così anche **Configurazione**. Il filtro non ti mostra mai più di quanto potevi vedere prima: un incidente privato resta visibile solo alle persone che possono vederlo.

Il filtro resta nell'indirizzo della pagina: salva tra i preferiti o condividi una home filtrata, oppure apri un elenco da lì e torna indietro, e la home è ancora filtrata. La home lo ricorda anche per te: è ancora impostato la prossima volta che la apri. **Cancella tutto** mostra di nuovo tutto il progetto. Il chip è offerto a chi può vedere a chi appartengono incidenti, avvisi, monitor, manutenzioni programmate e SLO. Per tutti gli altri la home non ha il chip, e un link a una home filtrata mostra tutto il progetto.

### L'elenco di benvenuto

La prima volta che un Proprietario del progetto o un Amministratore del progetto apre la Home di un nuovo progetto, la scheda lo saluta per nome e chiede **Cosa vuoi fare per prima cosa?** Scegli uno o più obiettivi, come **Sapere quando il mio sito web o la mia API non funziona**, e fai clic su **Continua**: la checklist conterrà i passaggi che servono a quegli obiettivi. Mentre scegli, indica quanti passaggi sono e quanto tempo richiedono circa. **Do solo un'occhiata** ti porta invece direttamente al resto della Home e lascia una riga per mostrare di nuovo la checklist. Per rispondere di nuovo in seguito, fai clic su **Cambia** nella checklist. A un progetto che usa già monitor, telemetria o reperibilità non viene chiesto.

Ogni passaggio si spunta da solo quando la cosa funziona, non quando esiste un record, e chiunque configuri il progetto vede la stessa lista, su ogni dispositivo:

| Passaggio | Completato quando | Apre |
| --- | --- | --- |
| **Importa dal tuo strumento attuale** | Un'importazione da un altro strumento termina. | **Importa da un altro strumento** |
| **Crea il tuo primo monitor** | Arriva il suo primo controllo. | La configurazione guidata **Sapere quando il mio sito web o la mia API non funziona**, o l'elenco **Monitor** per chi non può creare monitor. |
| **Collega un server o un cluster** | Arrivano le sue prime metriche. | La configurazione guidata **Connetti i tuoi server, Kubernetes o il cloud** |
| **Invia i tuoi primi log, metriche o trace** | Arrivano i primi log, metriche, trace, eccezioni o profili del progetto. | La configurazione guidata **Invia log, metriche e tracce, poi ricevi avvisi** |
| **Configura una policy di reperibilità** | Un avviso di prova viene confermato, un avviso raggiunge qualcuno, o una regola di reperibilità o un monitor esegue una policy che può raggiungere qualcuno. | La configurazione guidata **Avvisare la persona giusta quando qualcosa si guasta** |
| **Pubblica una pagina di stato** | Una pagina di stato mostra un monitor. | La configurazione guidata **Pubblica una pagina di stato**, o l'elenco **Pagine di stato** per chi non può creare pagine di stato. |
| **Invita il tuo team** | Qualcuno accetta il tuo invito. | **Utenti** |

Il passaggio da fare per primo è segnato con **Prossimo passaggio**. Con il piano Free di OneUptime Cloud, che include una persona, **Invita il tuo team** dice che serve il piano Growth e apre **Fatturazione**. Su un server self-hosted non ancora configurato, i suoi amministratori vedono invece la scheda del server sopra la checklist, con **Completa la configurazione**, che apre la dashboard di amministrazione.

Ogni passaggio indica quanto tempo richiede circa, la checklist quanto tempo resta circa, e il passaggio successivo ha un proprio pulsante **Avvia**.

Un passaggio il cui record esiste ma non funziona ancora dice perché sotto di sé, con le parole di **Stato della configurazione**: una pagina di stato che non mostra alcun monitor, un monitor che niente controlla, una policy di reperibilità che niente esegue o che non raggiunge nessuno, un invito che nessuno ha accettato. Il passaggio apre allora la pagina che lo risolve e, quando è il prossimo, il suo pulsante indica la soluzione, ad esempio **Aggiungi monitor**.

Una volta spuntato **Configura una policy di reperibilità**, e finché solo l'email può avvisarti, sotto resta **Ricevere chiamate via SMS o telefono**: apre la configurazione guidata **Avvisare la persona giusta quando qualcosa si guasta**, per aggiungere il tuo telefono o l'app mobile. Lo vede solo chi può creare policy di reperibilità.

Una configurazione guidata fa tutto il lavoro in una sola pagina, un passaggio alla volta, e termina con ciò che ha configurato e cosa fare dopo. Per riaprirne una più tardi, cerca il suo nome.

Accanto ai suoi passaggi, una configurazione guidata elenca ciò che configura, spuntato man mano che procedi, e indica quanto tempo richiede circa.

Sotto i passaggi, una riga apre **Come funziona OneUptime**: tutto ciò che fa OneUptime, e come si incastra.

```mermaid title="Quando compare la checklist di benvenuto"
flowchart TB
    open["Si apre la Home"] --> answered{"Obiettivi scelti<br/>o saltati?"}
    answered -->|"No"| question["Cosa vuoi fare<br/>per prima cosa?"]
    answered -->|"Sì"| hidden{"Nascosta<br/>da te?"}
    hidden -->|"Sì"| line["Una riga per<br/>mostrarla di nuovo"]
    hidden -->|"No"| done{"Tutti i passaggi<br/>fatti?"}
    done -->|"Sì"| gone["Altro da configurare,<br/>finché resta qualcosa"]
    done -->|"No"| shown["La checklist, con<br/>i passaggi rimasti"]
```

La checklist sparisce per tutti quando ogni passaggio è fatto. Per nasconderla prima, fai clic su **Nascondi**: resta nascosta solo per te, su ogni dispositivo, e rimane una riga con **Mostralo** e **Come funziona OneUptime**. Chi è stato invitato nel progetto come membro non vede la checklist. **Come funziona OneUptime** resta a un clic, in qualsiasi progetto: aprilo da **Aiuto** o con il pulsante accanto a **Esplora OneUptime**.

Una volta completata la checklist, **Altro da configurare** prende il suo posto sotto il titolo, come una scheda tra le altre: i passaggi essenziali che i tuoi obiettivi non hanno portato, come una pagina di stato e il tuo team, ciascuno finché non funziona, con **Ricevere chiamate via SMS o telefono** per primo finché solo l'email può avvisarti. Il suo **Nascondi** la nasconde per te, senza lasciare alcuna riga.

**Come funziona OneUptime** si apre su **Come si incastra tutto**: i quattro passaggi che un problema attraversa, **Rileva**, **Rispondi**, **Comunica** e **Migliora**, ognuno con i prodotti che lo svolgono. Poi vengono le categorie del menu **Prodotti**, ognuna con i suoi prodotti e a cosa serve ciascuno: scegline una, o passa alla successiva con i tasti freccia o **Avanti**. Fai clic su un prodotto per aprirlo. I prodotti che il tuo progetto nasconde non ci sono.

### Richiede attenzione

**Richiede attenzione** elenca per nome ciò che i numeri contano: gli incidenti aperti, gli avvisi aperti, i monitor non operativi, gli SLO a rischio e le manutenzioni in corso, prima i più urgenti. Per i prodotti che il tuo progetto usa, elenca anche i casi di sicurezza aperti, le esecuzioni di playbook in attesa di approvazione, i problemi aperti di sicurezza e di osservabilità dei dati, le eccezioni non risolte e i nuovi insight IA. Ogni riga mostra la gravità o lo stato, dice quando è iniziato un incidente o un avviso e quando termina una manutenzione, e apre l'elemento. Per ogni tipo ne mostra fino a cinque, con **Mostra tutti** per gli altri, che apre lo stesso elenco del suo numero. Quando non c'è nulla di aperto, dice **Nulla richiede la tua attenzione**.

Tra gli incidenti e gli avvisi, ciò che nessuno ha ancora riconosciuto viene per primo, in grassetto, come un'e-mail non letta. Appena qualcuno se ne occupa, la riga diventa discreta. Le righe di incidenti, avvisi, monitor, SLO e manutenzioni dicono anche di chi sono, oppure **Nessun proprietario**. **Per te** segna ciò che tocca a te: ne sei proprietario tu o uno dei tuoi team, vi ricopri un ruolo oppure sei di reperibilità per una policy di reperibilità che viene chiamata.

### Stato della configurazione

Quando qualcosa nella configurazione del progetto impedirebbe di avvisare le persone, **Richiede attenzione** termina con **Configurazione**: quante cose meritano un'occhiata. Apre **Stato della configurazione**, che inizia con una riga nel colore del rilevamento più grave: quanti problemi impedirebbero di avvisare le persone, quante cose sono da correggere, oppure **Niente da correggere**. Più in basso, la pagina elenca ciò che è configurato male, il più grave per primo, sotto **Gli avvisi non arriveranno**, **Da correggere** e **Suggerimenti**: un monitor che non avvisa nessuno, una policy di reperibilità che nulla esegue, una persona che non può essere avvisata, gli SMS disattivati, una pianificazione di reperibilità senza nessuno reperibile, una pagina di stato che non mostra alcun monitor, un dominio personalizzato il cui certificato SSL non è stato possibile emettere, una chiave di acquisizione con cui non è mai arrivato alcun dato. Ogni rilevamento dice in una frase cosa non va, con i nomi dei tuoi monitor, policy e persone in grassetto, i monitor o le policy che tocca dopo **Riguarda**, e subito sotto il pulsante che apre la sua correzione. Due si correggono lì stesso, dopo che una finestra di dialogo ha detto esattamente cosa cambierà: **Attiva SMS** (o le chiamate telefoniche, WhatsApp o Telegram), per chi può attivarlo, e **Crea regola di reperibilità**, che attiva la policy di reperibilità che scegli per un monitor che non avvisava nessuno. I rilevamenti di un monitor sono le interruzioni che nomina la sua scheda **Quando va giù**, e una policy di reperibilità che nulla esegue, o un dominio personalizzato che non apre la sua pagina di stato, lo dice anche in cima alla pagina della policy o della pagina di stato. Ogni proprietario che, secondo la scheda, l'email di creazione non raggiunge mai è anche un rilevamento da correggere, con la stessa pagina per sistemarlo. Una configurazione Twilio o un server di posta del progetto i cui messaggi non partono è un rilevamento che dice che gli avvisi non arriveranno, con da quando non funziona e, per i Proprietari del progetto e gli Amministratori del progetto, ciò che Twilio o il server di posta hanno risposto in **Dettagli**: **Apri Configurazione Twilio** o **Apri Configurazioni SMTP personalizzate** apre la sua tabella. Una connessione Slack o Microsoft Teams che rifiuta i messaggi di OneUptime, come un'app disinstallata da Slack, è un rilevamento che dice che gli avvisi non arriveranno, e una regola di notifica il cui canale rifiuta i suoi messaggi, come un canale archiviato, è da correggere: ciascuno dice da quando e, per chi può leggere la connessione o la regola, ciò che Slack o Microsoft Teams hanno risposto in **Dettagli**. **Collega di nuovo** apre la pagina del workspace, e **Apri Regole di notifica** le regole di notifica del progetto. Un host, un cluster Kubernetes o un host Docker che invia dati a OneUptime senza che alcun monitor generi avvisi su di esso è un suggerimento a sé: **Aggiungi monitor** apre le sue **Raccomandazioni**, dove i monitor consigliati vengono creati per esso, o per tutti quelli del suo tipo in una volta. Un rilevamento che il tuo team lascia così di proposito può essere nascosto con un motivo, per tutti, e ripristinato da **Ignorato**. La ricerca trova la pagina come **Stato della configurazione**, e Chiedi all'IA risponde a "la mia configurazione va bene?" partendo da essa.

### Il tuo progetto

**Il tuo progetto** conta i **Monitor**, le **Pagine di stato**, le **Policy di reperibilità**, gli **SLOs**, i **Servizi**, le **Dashboard** e i **Flussi di lavoro** del progetto, esclusi quelli archiviati. Ogni riga apre il suo elenco. Un tipo di cui il progetto non ha nessun elemento mostra **Configura** al posto di un numero.

**Prossime manutenzioni** elenca le prossime tre finestre di manutenzione programmata, prima la più vicina. Non compare quando non c'è nulla in programma.

### Esplora OneUptime

**Esplora OneUptime** mostra i prodotti del menu **Prodotti** una categoria alla volta, a partire dagli essenziali. Ogni prodotto dice a cosa serve e si apre quando ci fai clic. I prodotti che il tuo progetto nasconde sono nella sua ultima scheda, **Altri prodotti**, con una nota che dice che funzionano ancora.

## Orientarsi

Tutto in OneUptime si trova sotto **Prodotti** nella barra in alto. Il menu presenta i suoi gruppi come le righe di un unico elenco, e si apre sempre con il primo di essi, gli essenziali, espanso: Monitor, Incidenti, Avvisi, Reperibilità, Pagine di stato, Manutenzione programmata e SLOs. Ogni altro gruppo (Osservabilità, Sicurezza, IA e codice, Risorse, Infrastruttura, Cloud, Dashboard e automazione e Impostazioni) è compresso in una riga dello stesso elenco. Ogni riga nomina i prodotti del gruppo e dice quanti sono. Fai clic su una riga per espanderla o comprimerla, oppure raggiungila con i tasti freccia e premi **Enter**.

- **La ricerca trova tutto.** Digita nella casella di ricerca del menu per trovare qualsiasi prodotto per nome, per ciò che fa, o per una parola familiare come `k8s` o `RUM`. La ricerca guarda anche dentro i gruppi compressi.
- **Parti da dove sei.** Il gruppo della pagina in cui ti trovi si espande da solo, e i prodotti che hai aperto di recente sono elencati in alto.
- **Le tue scelte restano.** Il menu ricorda, nel tuo browser, quali degli altri gruppi hai espanso o compresso. Gli essenziali sono di nuovo espansi ogni volta che apri il menu, anche se li avevi compressi.
- **Su un telefono**, il pulsante del menu elenca i prodotti allo stesso modo: gli essenziali espansi in alto, e ogni altro gruppo come una riga che si apre con un tocco.
- **Prodotti che il progetto non usa.** Un Proprietario del progetto o un Amministratore del progetto può nasconderli in **Impostazioni del progetto → Base → Prodotti**. Un prodotto nascosto passa in **Altri prodotti**, l'ultima riga del menu: la ricerca lo trova ancora, le sue pagine funzionano e i suoi dati continuano ad arrivare. Quando uno inizia a ricevere dati, la Home lo dice a chi può mostrarlo di nuovo.
- **Fissare.** Tieni un prodotto nella barra in alto, accanto a **Home** e **Prodotti**: premi la puntina sulla sua scheda nel menu, oppure **Fissa** accanto al titolo della sua pagina. Puoi fissarne cinque, e ti seguono in ogni browser. Su un telefono, i prodotti fissati vengono per primi nel menu.
- **Cosa è in uso.** In ogni gruppo tranne gli essenziali e le impostazioni, i prodotti che il tuo progetto usa vengono per primi, e uno che non hai ancora configurato dice **Non configurato**. Su OneUptime Cloud, un prodotto che il tuo piano non include nomina il piano che lo include.

### Le barre in alto

Due barre attraversano la parte alta di ogni pagina.

| Dove | Cosa c'è |
| --- | --- |
| In alto a sinistra | Il selettore di progetti: passare a un altro dei tuoi progetti, o crearne uno nuovo. |
| In alto a destra | **Cerca** e **Chiedi all'IA**, **Reperibile** finché sei reperibile, la campanella delle notifiche con [ciò che ti aspetta](#che-cosa-conta-la-campanella), **Aiuto**, e la tua foto, che apre il menu del tuo [account](/docs/introduction/your-account). |
| Sotto | **Home** e **Prodotti** a sinistra, **Impostazioni utente** a destra: come OneUptime ti raggiunge in questo progetto. |

**Aiuto** inizia da ciò che aiuta a imparare: **Guida rapida**, **Come funziona OneUptime**, **Glossario** e questa documentazione (**Documentazione**). Sotto ci sono l'elenco **Scorciatoie da tastiera** e il supporto via e-mail e su Slack. Su un tablet o in una finestra stretta, **Chiedi all'IA** viene tolto per fare spazio: si trova tra le azioni di **Cerca**. Su un telefono, **Cerca** e **Aiuto** passano in cima all'elenco del pulsante del menu, **Aiuto** subito sotto **Cerca**; la campanella e la tua foto restano.

Una parola con una linea tratteggiata sotto, come **Sonde** nel modulo di un nuovo monitor, dice cosa significa quando la indichi, la raggiungi con Tab o la tocchi. Il suo **Leggi di più** apre la parola nel [Glossario](/docs/introduction/glossary).

### Che cosa conta la campanella

La campanella conta gli incidenti, gli avvisi e gli episodi che nessuno ha ancora riconosciuto, in tutti i progetti di cui fai parte, e separa i tuoi da quelli degli altri.

| Sulla campanella | Che cosa significa |
| --- | --- |
| Un numero rosso | Tanti aspettano te: tu o uno dei tuoi team siete proprietari di loro o dell'episodio di cui fanno parte, hai un [ruolo incidente](/docs/incidents/settings#ruoli-incidente) su di essi, oppure sei di turno in una policy di reperibilità che allertano. Uno che non è di nessuno e non allerta nessuno aspetta tutti, quindi è anche nel tuo numero. |
| Un punto | Niente aspetta te, ma altri hanno qualcosa da riconoscere, oppure è rimasto qualcosa di aperto in un prodotto che usi. |
| Niente | Non resta nulla da riconoscere. |

Premi la campanella per vedere che cosa c'è dietro il numero: **In attesa di te**, poi **In attesa di altri**. Ogni riga apre l'elenco di ciò che ha contato, esattamente, in tutti i tuoi progetti: **Incidenti attivi**, **Avvisi attivi** o l'elenco dei loro episodi. Lì, **Tutti**, **Non riconosciuto**, **In attesa di te** e **In attesa di altri** sono a un clic l'uno dall'altro. Ciò che qualcuno riconosce lascia la campanella in pochi secondi, e resta nel suo elenco finché non è risolto.

La campanella contiene anche i tuoi inviti in sospeso e, sotto **In questo progetto**, ciò che è aperto nei prodotti che usi, come le eccezioni non risolte. Niente di tutto questo è nel numero rosso.

### Pagine ed elenchi

Sopra il titolo di ogni pagina, un percorso come *Progetto › Docker › Impostazioni › Regole del proprietario* dice dove si trova la pagina. Ogni passo prima dell'ultimo apre la sua pagina.

- **Gli elenchi si aggiornano da soli.** Quando un incidente, un avviso, un monitor o un evento di manutenzione viene creato, modificato o eliminato ovunque, gli elenchi di incidenti, avvisi, episodi, monitor ed eventi di manutenzione lo mostrano in pochi secondi, senza ricaricare, e così i conteggi accanto a loro nei menu laterali. I conteggi della campanella, e gli elenchi **Incidenti attivi**, **Avvisi attivi**, **Episodi di incidente attivi** ed **Episodi di avviso attivi**, seguono tutti i progetti di cui fai parte, non solo quello aperto. Mentre sei nel mezzo di qualcosa in un elenco, ad esempio con righe selezionate o una finestra di dialogo aperta, l'elenco aspetta e si aggiorna quando hai finito.
- **Su un telefono i chip dei filtri si richiudono** dietro **Filtro**, così l'elenco comincia più in alto. I chip che hai impostato restano in vista, con **Cancella tutto**. Premi **Filtro** per vedere tutti i chip, e di nuovo per richiuderli.
- **Gli elenchi ricordano i tuoi filtri.** La home e gli elenchi di incidenti, avvisi, dei loro episodi, monitor, policy di reperibilità, pianificazioni di reperibilità e policy chiamate in entrata si aprono con gli ultimi filtri che vi hai impostato, diversi per ogni progetto. I chip mostrano che cosa è impostato, e **Cancella tutto** lo cancella anche per la prossima volta. Un link che imposta filtri propri mostra quelli e lascia i tuoi com'erano. Restano in questo browser finché non ti disconnetti. Una ricerca non viene ricordata.
- **Io** e **I miei team** vengono per primi nel filtro **Proprietario** di ogni elenco con proprietari, come incidenti, avvisi, monitor e policy di reperibilità: **Io** trova ciò di cui sei proprietario, e **I miei team** ciò di cui sono proprietari i team di cui sei membro. Un link o una vista salvata li conserva così come sono, quindi chi lo apre vede i propri, e **I miei team** ti segue quando entri in un team e quando ne esci. Finché non sei in nessun team, **I miei team** non viene proposto.
- La voce **Colonne** nel menu **⋯** di un elenco sceglie quali colonne mostra l'elenco e in che ordine, e le conserva per te in questo browser. Un Proprietario del progetto o un Amministratore del progetto può anche spuntare lì **Mostra queste colonne a tutti in questo progetto**: chi non ha scelto le proprie colonne per quell'elenco vede queste, e **Reimposta i valori predefiniti del progetto** riporta le tue a queste.
- La voce **Righe compatte**, nello stesso menu, disegna più basse le righe di ogni elenco, così un elenco lungo ne mostra circa un quinto in più. La scelta resta in questo browser.
- **Creato da** e **Creato** dicono chi ha creato ogni record di un elenco, e quando. Sono due colonne in più in **Colonne**, disattivate finché non le attivi, in ogni elenco di cose che le persone creano, come monitor, pagine di stato e flussi di lavoro. **Creato da** nomina la persona, la chiave API o il flusso di lavoro, oppure **OneUptime** per ciò che ha aggiunto da sé. Un elenco con il pulsante **Filtro** filtra anche per **Creato da**, perfino per chi ha lasciato il progetto.
- **Su un telefono, o in un riquadro troppo stretto per le sue righe, un elenco si mostra come riquadri, uno per riga.** La fascia sopra di essi dice in che ordine sono, ad esempio **Ordinato per Nome**: premila per scegliere la colonna di ordinamento, e **Crescente** o **Decrescente**.
- **Le pagine di un incidente si aprono con il suo numero.** Il titolo, il suo passo nel percorso e la scheda del browser mostrano `INC-42 Checkout is down`, e così le finestre di dialogo che lo nominano, perciò gli incidenti con lo stesso titolo si distinguono. Avvisi, eventi di manutenzione ed episodi fanno lo stesso.

## Cercare una pagina, un'impostazione o un'azione

Premi **Cmd+K** (Mac) o **Ctrl+K** (Windows e Linux), oppure fai clic sull'icona di ricerca nella barra in alto, e inizia a digitare. La ricerca trova:

- **Ogni pagina dei menu**, con il nome che il menu le dà: Chiavi API, Elimina progetto, Pianificazioni di reperibilità, Gravità incidente, i tuoi Metodi di notifica. Ogni risultato dice dove si trova, per esempio *Impostazioni del progetto › Avanzato*, così le pagine con lo stesso nome (Campi personalizzati in Incidenti, Avvisi e Monitor) si distinguono facilmente.
- **Le impostazioni di una pagina**, con il nome che mostra la loro scheda o il loro interruttore: *Richiedi l'SSO per l'accesso* trova SSO, e *Configurazioni SMTP personalizzate* trova Canali di notifica. Digita il nome in inglese o nella tua lingua.
- **Azioni**, in base a ciò che vuoi fare: Dichiara incidente, Crea monitor, o Delete Project, che apre la Zona pericolosa. Crea pagina di stato, Crea policy di reperibilità, Crea pianificazione di reperibilità, Crea dashboard, Crea flusso di lavoro e Invita utente aprono il modulo sul loro elenco. Un'azione che modifica qualcosa viene offerta solo a chi ha il permesso di farla.
- **I tuoi monitor, incidenti, avvisi, pagine di stato e policy di reperibilità**, per nome, e incidenti e avvisi anche per numero, come `INC-42`. Ogni risultato di un incidente o di un avviso comincia con il suo numero, così due con lo stesso titolo si distinguono.
- **Le persone del tuo progetto**, per nome o email, sotto Utenti: ognuna apre la pagina di quella persona. Trovi le persone che la pagina Utenti ti mostra.
- **Le pagine di un record**: su una pagina di stato, *sso* apre la sua pagina Single Sign-On. Altrove, aggiungi il nome del record o il suo tipo: *status page sso*, oppure *acme subscribers* per gli iscritti di una pagina di stato chiamata Acme. Vengono proposti solo i record che puoi vedere, e una pagina rinominata si trova ancora con il vecchio nome, come *advanced settings*.
- **La documentazione**, in un gruppo *Documentazione* sotto tutto il resto: le pagine e le sezioni le cui parole corrispondono a ciò che digiti, nella tua lingua, anche con un errore di battitura. Ognuna si apre in una nuova scheda, così non perdi il punto in cui eri.

La ricerca legge ciò che digiti come lo intendi:

- Maiuscole, accenti, spazi e trattini non contano: *on-call*, *on call* e *oncall* trovano le stesse pagine, e le parole possono essere in qualsiasi ordine.
- Conosce altre parole per molte pagine, in inglese: *pager* o *escalation* per Policy di reperibilità, *rota* per Pianificazioni di reperibilità, *2fa* per l'autenticazione a due fattori, *remove project* per Elimina progetto.
- Aggiungi il nome del prodotto per restringere una ricerca: *incident custom fields* trova la pagina Campi personalizzati degli incidenti.
- Un piccolo errore di battitura, come *incidnet*, trova comunque ciò che intendevi quando nulla corrisponde esattamente.

Con la casella di ricerca vuota, la ricerca elenca le pagine aperte di recente, le azioni e i prodotti.

## Scorciatoie da tastiera

Premi `?` in qualsiasi punto della dashboard per vedere tutte le scorciatoie, oppure apri **Aiuto** e scegli **Scorciatoie da tastiera**. Su un Mac, `Mod` è il tasto Comando; su Windows e Linux è Ctrl.

| Tasti | Cosa fanno |
| --- | --- |
| `Mod` + `K` | Aprire la palette dei comandi: cercare qualsiasi pagina, impostazione o azione. |
| `Mod` + `I` | Chiedere all'IA di ciò che stai guardando. |
| `/` | Cercare nell'elenco di questa pagina. |
| `?` | Mostrare le scorciatoie da tastiera. |
| `Esc` | Chiudere una finestra di dialogo o un pannello. |

### Andare a un prodotto

Premi `g` e poi una lettera per andare direttamente a un prodotto. Premi la lettera entro 1,5 secondi da `g`.

| Tasti | Va a |
| --- | --- |
| `g` poi `h` | Home |
| `g` poi `m` | Monitor |
| `g` poi `i` | Incidenti |
| `g` poi `a` | Avvisi |
| `g` poi `o` | Reperibilità |
| `g` poi `s` | Pagine di stato |
| `g` poi `e` | Manutenzione programmata |
| `g` poi `d` | Dashboard |
| `g` poi `l` | Log |
| `g` poi `t` | Tracce |
| `g` poi `p` | Impostazioni del progetto |

Le scorciatoie non ti intralciano. `?`, `/` e `g` non fanno nulla mentre digiti in un campo, e nulla ti porta via dalla pagina mentre una finestra di dialogo è aperta, così un tasto premuto per sbaglio non può farti perdere un modulo compilato a metà. Ogni altro prodotto è a una ricerca di distanza con `Mod` + `K`.

### Su un incidente, un avviso o un episodio

Questi tasti funzionano sulla pagina di un incidente, di un avviso o di uno dei loro episodi. Fanno la stessa cosa dei pulsanti nella sua intestazione e chiedono conferma prima di cambiare qualcosa.

| Tasti | Cosa fanno |
| --- | --- |
| `a` | Riconoscerlo. |
| `n` | Portarlo allo stato successivo. |
| `r` | Risolverlo. |
| `u` | Pubblicare un aggiornamento. |

## Passaggi successivi

:::cards
- [Guida rapida](/docs/introduction/quickstart): Seguire l'elenco di benvenuto, passaggio per passaggio.
- [Il tuo account](/docs/introduction/your-account): Il tuo profilo, la sicurezza dell'accesso, la lingua e il tema.
- [Chiedi all'IA](/docs/ai/ask-ai): Cosa può rispondere e fare per te Ask AI.
- [Concetti fondamentali](/docs/introduction/core-concepts): Cosa sono monitor, incidenti, avvisi e reperibilità.
:::
