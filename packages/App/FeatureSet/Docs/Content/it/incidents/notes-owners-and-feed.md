# Note, proprietari e feed degli incidenti

Ogni incidente raccoglie una traccia scritta mentre ci lavorate: aggiornamenti per i vostri clienti, note di lavoro per il vostro team e un feed delle attività di tutto ciò che è successo. Questa pagina tratta la scrittura di note pubbliche e private, chi raggiunge ciascuna, il feed dell'incidente e i proprietari che vengono informati di ogni cambiamento.

:::cards
- [Pubblicare una nota pubblica](#pubblicare-una-nota-pubblica): Dite ai clienti ciò che sapete, sulla pagina di stato e tramite notifica.
- [Quando vengono avvisati gli iscritti](#quando-una-nota-pubblica-raggiunge-davvero-gli-iscritti): I controlli che una nota pubblica supera, e il suo badge.
- [Il feed dell'incidente](#il-feed-dellincidente): La cronologia di tutto ciò che è successo.
- [Proprietari](#proprietari): Chi è responsabile, e che cosa gli viene detto.
:::

## Come funziona

Una parte di ciò che scrivete è per i vostri clienti — l'aggiornamento che esce sulla pagina di stato alle 02:14 per dire che avete trovato il deploy difettoso. Il resto è per il vostro team — lo stack trace che qualcuno ha incollato, il grafico che finalmente ha avuto senso, la decisione di fare failover. OneUptime tiene separati questi due pubblici, e registra entrambi sull'incidente.

```mermaid title="Chi legge ciò che scrivete su un incidente"
flowchart TB
    subgraph write["Ciò che scrivete"]
        direction LR
        public["Nota pubblica"]
        private["Nota privata"]
    end
    public --> page["Pagina di<br/>stato e<br/>iscritti"]
    public --> owners["Proprietari<br/>dell'incidente"]
    private --> owners
    public --> feed["Incidente Feed"]
    private --> feed
```

Le **Note pubbliche** vengono pubblicate sulla vostra pagina di stato e possono avvisare gli iscritti. Le **Note private** (il modello `IncidentInternalNote`) restano dentro la dashboard. Sotto entrambe ci sono l'**Feed dell'incidente**, una cronologia in sola aggiunta che registra tutto ciò che è successo all'incidente, e l'elenco dei **Proprietari**, che decide chi viene informato.

Tutto si trova nel menu laterale dell'incidente: **Note → Note pubbliche**, **Note → Note private** e **Team → Proprietari**. Il feed si trova nella pagina **Panoramica** dell'incidente.

## Note pubbliche e note private a confronto

I due tipi di nota si somigliano nella dashboard e si comportano in modo molto diverso.

|                               | Nota pubblica                                                       | Nota privata                                                    |
| ----------------------------- | ------------------------------------------------------------------- | --------------------------------------------------------------- |
| Modello                       | `IncidentPublicNote`                                                | `IncidentInternalNote`                                          |
| Mostrata sulle pagine di stato | Sì, come parte della cronologia dell'incidente                     | Mai — nulla nell'app delle pagine di stato le legge             |
| Ora di pubblicazione          | `postedAt`, che potete impostare voi                                | Nessuna: marcata e ordinata per `createdAt`                     |
| Avvisa gli iscritti           | Quando **Avvisa gli iscritti della pagina di stato** è attivo                  | Mai: non ha alcun campo per gli iscritti                        |
| Allegati raggiungibili da     | I visitatori della pagina di stato, tramite una route della pagina di stato | Solo l'API autenticata della dashboard                    |
| Avvisa i proprietari          | Sì                                                                  | Sì                                                              |

**Che cosa significa davvero «privata».** Significa «non pubblicata sulla pagina di stato» — non «riservata a un gruppo più ristretto di persone». I ruoli integrati che possono leggere un incidente leggono entrambi i tipi di nota, quindi chiunque possa leggere l'incidente di solito può leggerne le note private; in un ruolo personalizzato sono permessi distinti, **Read Incident Status Page Note** e **Read Incident Internal Note**. Se dovete limitare chi può vedere un incidente in assoluto, usate il flag **Incidente privato** (`isPrivate`) sull'incidente stesso, che lo nasconde da ogni pagina di stato e lo limita agli utenti proprietari dell'incidente, ai membri dei suoi team proprietari e agli Amministratori del progetto e Proprietari del progetto. Un incidente privato non accetta alcuna nota pubblica: vedi [Gli incidenti privati accettano solo note private](#gli-incidenti-privati-accettano-solo-note-private).

**I proprietari vedono entrambe.** L'attività di notifica ai proprietari interroga insieme note pubbliche e private. Una nota privata è privata per i vostri iscritti, non per le persone che rispondono.

| Se volete…                                                        | Scegliete         |
| ----------------------------------------------------------------- | ----------------- |
| Dire ai clienti che cosa sapete e quando ne saprete di più        | **Nota pubblica** |
| Retrodatare un aggiornamento che avete già inviato altrove        | **Nota pubblica** |
| Registrare un'ipotesi, un comando eseguito o un vicolo cieco      | **Nota privata**  |
| Allegare un dump della memoria o lo screenshot di una dashboard interna | **Nota privata** |

## Pubblicare una nota pubblica

:::steps
### Aprire le note pubbliche

Aprite l'incidente e scegliete **Note → Note pubbliche** nel suo menu laterale. L'editor sopra le note dice chi leggerà la nota prima che la pubblichiate: **Public · Visible on your status page**, oppure **Public · No status page shows this incident yet** finché nessuna pagina di stato mostra l'incidente.

### Scrivere l'aggiornamento

Scrivete la nota in Markdown, oppure partite da uno dei vostri **Modelli** o da **Bozza con IA**. Aggiungete file con **Allega** se gli iscritti devono vederli.

### Decidere chi viene informato

Lasciate **Avvisa gli iscritti della pagina di stato** spuntata per avvisare gli iscritti, oppure togliete la spunta per pubblicare in silenzio. **Verranno notificati**, sotto, mostra quali pagine di stato raggiungerà la nota, e **Anteprima** mostra l'e-mail che riceveranno.

### Pubblicarla

Fate clic su **Pubblica aggiornamento**, oppure premete Ctrl+Invio (⌘+Invio su un Mac). La nota compare in cima all'elenco, con un badge che segue la sua notifica.
:::

Lo stesso editor si apre in cima al feed dell'incidente, nella pagina **Panoramica** dell'incidente (vedete [Il feed dell'incidente](#il-feed-dellincidente)), quindi una nota si scrive allo stesso modo da entrambi i punti.

| Controllo                          | Scopo                                                                                                                                         |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| La nota                            | Il corpo, in Markdown. Obbligatorio.                                                                                                          |
| **Modelli**                        | Inserisce uno dei vostri modelli di nota nella nota, dopo ciò che avete già digitato. Vedete [Modelli di note](#modelli-di-note).              |
| **Bozza con IA**                  | Stende la nota a partire dall'incidente, perché la modifichiate. Vedete [Generare una nota con l'IA](#generare-una-nota-con-lia).             |
| **Allega**                         | File condivisi con gli iscritti sulla pagina di stato. Facoltativo.                                                                           |
| **Pubblicata ora**                     | Quando la nota dice di essere stata pubblicata: il momento in cui la pubblicate, a meno che non scegliate qui un'ora precedente, nel vostro fuso orario attuale. |
| **Avvisa gli iscritti della pagina di stato** | Casella di controllo. Attiva per impostazione predefinita, a meno che l'incidente non sia stato dichiarato senza avvisare gli iscritti — allora parte disattivata. Disattivatela per pubblicare in silenzio. |

**Una nota iniziata resta conservata finché non la pubblicate.** Mentre scrivete, l'editor dice **Bozza salvata**: il vostro browser conserva il testo della nota, la sua ora di pubblicazione e la vostra scelta sugli iscritti, separatamente per ogni incidente e ogni tipo di nota. **Chiudi** richiude l'editor senza chiedere nulla, e potete lasciare la pagina o chiudere la scheda e riprendere da dove eravate, dal feed o dalla pagina delle note. La bozza scompare quando la pubblicate, quando scegliete **Elimina bozza**, quando vi disconnettete e, da sola, sette giorni dopo la vostra ultima modifica. I file aggiunti con **Allega** non vengono conservati: dopo aver ricaricato la pagina, aggiungeteli di nuovo.

**Gli incidenti silenziosi restano silenziosi.** Se un incidente è stato dichiarato con **Notifica gli iscritti alla pagina di stato** disattivata (o come incidente privato), i suoi iscritti non ne sono mai stati informati, quindi una nota pubblica non dovrebbe essere la prima cosa che sentono. Su un incidente del genere la casella parte disattivata, con una riga sotto che spiega perché. Potete comunque spuntarla per avvisare gli iscritti di quella nota. Le note pubblicate senza una scelta esplicita seguono la stessa regola: le note da Slack e Microsoft Teams, i flussi di lavoro e le richieste API che omettono `shouldStatusPageSubscribersBeNotifiedOnNoteCreated`. Un `true` o un `false` espliciti vengono sempre mantenuti. Le note pubbliche sugli [eventi di manutenzione](/docs/status-pages/subscribers#eventi-di-manutenzione) e sugli [episodi di incidenti](/docs/status-pages/subscribers#episodi-degli-incidenti) seguono una regola simile, in base al fatto che l'evento o l'episodio stesso abbia avvisato gli iscritti alla sua creazione. Un incidente o un episodio privato non accetta alcuna nota pubblica.

**Vedere chi raggiungerà la nota.** Finché **Avvisa gli iscritti della pagina di stato** è spuntata, una riga **Verranno notificati** sotto di essa elenca le pagine di stato a cui andrà la nota, con un numero di iscritti «fino a» per canale, e le pagine che elencano i monitor dell'incidente ma non verranno informate, con il motivo. Quando nessuno verrà informato non mostra nulla, a meno che il motivo sia l'ambito delle pagine di stato dell'incidente; perché nessuno verrà informato (l'incidente è nascosto, nessuna pagina di stato lo mostra o le pagine che lo mostrano non inviano nulla) lo dice la riga sotto la casella. Segue l'ambito delle pagine di stato dell'incidente, così una nota su un incidente limitato a due pagine di sede dice che raggiungerà quelle due. Vedete [Una pagina di stato per pubblico](/docs/status-pages/one-status-page-per-audience).

**Vedere che cosa riceveranno.** Accanto alla stessa casella, **Anteprima** mostra l'e-mail che riceveranno gli iscritti di ciascuna di quelle pagine di stato per la nota che state scrivendo, e quale modello usa e perché. Resta grigia finché la nota non ha del testo. **Inviami un test** invia quell'e-mail all'indirizzo del vostro account, e a nessun altro. Vedete [Iscritti e annunci](/docs/status-pages/subscribers#vedere-lanteprima-dellemail-prima-dellinvio).

> [!TIP]
> **L'ora di pubblicazione è il vero orario della nota.** Le pagine di stato ordinano e mostrano le note pubbliche per `postedAt`, non per quando le avete digitate — quindi, se state aggiornando la pagina di stato con un aggiornamento inviato 40 minuti fa, scegliete **Pubblicata ora** e impostate quando è avvenuto davvero. Se una nota arriva tramite l'API (`/api/incident-public-note`) senza ora, OneUptime le assegna l'ora attuale.

Ogni nota mostra chi l'ha scritta, la sua ora di pubblicazione, il Markdown visualizzato con i suoi allegati e, nella sua intestazione, a che punto è la sua notifica agli iscritti. **Cerca nelle note…** trova le note in base a ciò che dicono, e il feed si può leggere dal più recente o dal meno recente. I link ad altri siti e agli allegati si aprono in una nuova scheda. Le righe che iniziano con `>` si vedono come una citazione; fatela iniziare con una riga a sé, `> [!NOTE]`, `> [!TIP]` o `> [!WARNING]`, per mostrarla invece come un riquadro in evidenza.

## Pubblicare una nota privata

**Note → Note private** è volutamente più semplice. È lo stesso editor, che dice **Privato · Solo chi può vedere questo incidente può leggerlo**, con la nota, **Modelli**, **Bozza con IA** e **Allega** per i file, che può aprire solo chi può leggere la nota. La riga **Scrivi una nota privata…** in cima al feed dell'incidente lo apre sul posto. Tramite l'API, le note private sono `/api/incident-internal-note`.

Niente ora di pubblicazione, niente casella per gli iscritti — la nota viene marcata con l'ora in cui viene creata.

Entrambi i tipi di nota si scrivono nell'editor Markdown, che annida gli elementi di elenco con **Aumenta rientro** e **Riduci rientro** — oppure Tab e Maiusc+Tab — e mantiene gli elenchi, i link e la formattazione di ciò che incollate da Word, Google Docs o un'altra pagina di OneUptime. Ctrl+Z annulla un rientro aumentato o ridotto, e in modalità visuale anche i blocchi e gli incollaggi inseriti dall'editor, in ordine con ciò che avete digitato. Un blocco di codice copiato da una nota si reincolla come blocco di codice, e una parola copiata da uno di essi come codice in linea. Vedete [Dichiarare un incidente](/docs/incidents/declaring-incidents#passaggio-1-dettagli-dellincidente).

## Gli incidenti privati accettano solo note private

Un incidente privato non è su nessuna pagina di stato e non avvisa nessun iscritto (vedi [Tenere un incidente fuori dalla pagina di stato](/docs/incidents/states-and-severities#tenere-un-incidente-fuori-dalla-pagina-di-stato)), quindi una nota pubblica su di esso non raggiungerebbe nessuno di coloro per cui è stata scritta. OneUptime non la offre:

- **La sua pagina delle note pubbliche** dice «Questo incidente è privato, quindi non è possibile aggiungervi note pubbliche. Usa una nota privata.» al posto dell'editor, con un pulsante **Aggiungi nota privata** che apre le sue note private. Nell'editor in cima al suo feed, **Pubblico** è bloccato e dice lo stesso.
- **Quando se ne cambia lo stato**, la finestra di dialogo raccoglie una nota privata sotto **Aggiungi una nota privata** al posto di quella pubblica e non chiede nulla sugli iscritti. L'azione di massa **Cambia stato** aggiunge la sua nota come nota privata a ogni incidente privato che sposta e non avvisa nessuno al riguardo.
- **In Slack e Microsoft Teams**, un 📣 o 📢 su un messaggio del suo canale salva il messaggio come nota privata, e la conferma dice perché.
- **Tramite l'API, i flussi di lavoro e OneUptime AI**, una nota pubblica su di esso viene rifiutata con la stessa frase, e un cambio di stato inviato con una nota pubblica viene rifiutato per intero, quindi lo stato non cambia. I promemoria delle note pubbliche di una regola SLA aspettano che torni pubblico; i suoi promemoria privati vengono pubblicati come sempre.

Le note pubbliche pubblicate prima che l'incidente diventasse privato restano. Si possono ancora leggere, modificare ed eliminare, ma nulla propone di avvisarne gli iscritti. Rendendo di nuovo pubblico l'incidente e attivando **Visibile sulla pagina di stato**, tornano sulle sue pagine di stato e si possono aggiungere nuove note pubbliche. Gli episodi di incidente funzionano allo stesso modo.

## Allegati delle note

Entrambi i tipi di nota accettano allegati tramite il pulsante **Allega** dell'editor, ed entrambi mostrano sotto il corpo della nota un elenco degli allegati con un link **Download attachment** per ogni file.

Dove divergono è in chi può recuperare il file:

- **Gli allegati delle note pubbliche** possono essere scaricati dai visitatori della pagina di stato tramite una route della pagina di stato, insieme alla nota stessa.
- **Gli allegati delle note private** sono raggiungibili solo tramite l'API autenticata della dashboard. Non esiste alcuna route della pagina di stato per loro.

Questo rende gli allegati la stessa decisione pubblico/privato del testo della nota. Un'immagine della cronologia rivolta ai clienti va in una nota pubblica; un dump di configurazione in una privata.

Le immagini seguono la stessa decisione. Un'immagine che incollate o trascinate in una nota, o che aggiungete con **Carica immagine**, viene salvata nel progetto dell'incidente e mostrata dentro la nota, e chi può vederla segue la nota:

- **In una nota privata** — o in una nota pubblica prima che venga pubblicata — un'immagine viene mostrata solo ai membri del progetto che possono leggere la nota, o un altro record che mostra l'immagine, che hanno effettuato l'accesso come richiede il progetto, e alla persona che l'ha aggiunta. Un membro il cui ruolo legge solo i monitor non la vede, nemmeno con il suo indirizzo. Chiunque altro apra il suo indirizzo non vede nulla, come se lì non ci fosse alcuna immagine.
- **In una nota pubblica** un'immagine viene mostrata a tutti coloro che possono vedere la nota: sulla pagina di stato, e nelle e-mail che ricevono i suoi iscritti. Una nota pubblica viene mostrata con il suo incidente, mai senza: finché l'incidente è nascosto dalle pagine di stato o privato, anche le immagini delle sue note vengono mostrate solo ai membri del progetto che possono leggerle.

Ogni caricamento parte privato, sia dalla dashboard sia dall'API. Un'immagine è visibile a tutti solo finché qualcosa che mostrano le vostre pagine di stato la contiene: una nota pubblica finché il suo incidente, episodio o evento di manutenzione è mostrato sulle pagine di stato, un annuncio da quando inizia a essere mostrato, la descrizione dell'incidente finché l'incidente è **Visibile sulla pagina di stato** e non privato, il suo post-mortem una volta pubblicato anche lì, la descrizione di un episodio o di un evento di manutenzione finché è mostrato sulle pagine di stato (mai finché l'episodio è privato), e le descrizioni di panoramica, di gruppo e di risorsa della pagina di stato stessa. Quando questo smette di valere — l'incidente viene nascosto o reso privato, l'immagine viene tolta dal testo, la nota o l'incidente vengono eliminati — l'immagine torna privata, a meno che qualcos'altro che mostrano le vostre pagine di stato la contenga ancora. La descrizione e il messaggio di ringraziamento di un modulo mostrano le loro immagini a tutti allo stesso modo, finché il modulo accetta invii.

Un'immagine privata segue ciò che il membro può leggere, ovunque sia mostrata: in una nota, una descrizione, un modello, un campo personalizzato o le impostazioni degli incidenti di un monitor, un membro la vede quando può leggere uno dei record che la mostrano. Un'immagine che nessun record mostra più — tolta dal testo, o con la sua nota o il suo incidente eliminati — viene mostrata solo alla persona che l'ha aggiunta, quindi togliere un'immagine è il modo per riprenderla. La persona che ha aggiunto un'immagine la vede sempre, così l'immagine resta visibile mentre scrive, prima che la nota venga salvata.

Leggere una nota tramite l'API, Terraform o un flusso di lavoro elenca solo gli allegati che il lettore può aprire: i file del progetto della nota e i file pubblici. Un allegato che una nota nomina da un altro progetto viene omesso dall'elenco, come se la nota non lo avesse.

## Generare una nota con l'IA

L'editor ha un pulsante **Bozza con IA**, su entrambe le pagine delle note e in cima al feed. Invia l'incidente al [provider LLM](/docs/ai/llm-provider) del vostro progetto e mette il Markdown generato nella nota, dove lo modificate prima di pubblicarlo — nulla viene pubblicato automaticamente.

| Finestra                               | Che cosa scrive                                                      | Modelli                                                           |
| -------------------------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------- |
| **Genera nota pubblica con l'IA**       | Una nota rivolta ai clienti, da un'analisi dei dati dell'incidente.  | **Status Update**, **Resolution Notice**, **Maintenance Update**  |
| **Genera nota privata con l'IA**      | Una nota tecnica interna.                                            | **Investigation Update**, **Technical Analysis**, **Shift Handoff** |

Dietro il pulsante, la dashboard invia una richiesta a `/incident/generate-note-from-ai/{incidentId}` con il modello scelto e un tipo di nota `public` o `internal`.

Ciò che viene inviato è il testo dell'incidente. Un'immagine o un file incorporato al suo interno — uno screenshot incollato nella descrizione, ad esempio — viene sostituito da una breve indicazione come `[image omitted: PNG, 340 KB]`, e ogni campo di testo viene troncato a 16.000 caratteri, così un unico grosso incollaggio non scalza mai il resto. L'incidente stesso conserva le sue immagini.

## Modelli di note

Se il vostro team scrive gli stessi tre aggiornamenti a ogni disservizio, salvateli una volta. Il menu **Modelli** dell'editor li elenca, su entrambe le pagine delle note e in cima al feed, e sceglierne uno lo inserisce nella nota.

I modelli sono condivisi tra note pubbliche e private: un unico elenco di modelli serve entrambe, e lo stesso modello può essere inserito in entrambi i tipi di nota.

I segnaposto di un modello — `{{incident.title}}`, `{{incident.state}}`, `{{incident.customFields.impact}}` e gli altri elencati in [Modelli di note](/docs/incidents/settings#modelli-di-note) — vengono compilati con i valori attuali dell'incidente quando lo scegliete, sia nelle pagine delle note sia nelle finestre **Riconosci** e **Risolvi**. Ciò che avevate già digitato non viene mai modificato, e un segnaposto senza valore resta come è scritto.

> [!IMPORTANT]
> Rileggete la nota compilata prima di pubblicarne una pubblica: `{{incident.affectedStatusPages}}` nomina ogni pagina di stato che l'incidente raggiunge, e la leggono gli iscritti di tutte.

Li gestite in **Incidenti → Impostazioni → Modelli e note → Modelli di note** — la scheda si intitola **Modelli di nota pubblica o privata per gli incidenti** e il suo modulo è di una sola pagina: **Nome del modello** e **Descrizione del modello**, entrambi obbligatori, poi il corpo. Prima che ne abbiate uno, il menu **Modelli** lo dice e rimanda lì.

## Pubblicare note da Slack o Microsoft Teams

Se avete collegato un'area di lavoro, i responder non devono mai lasciare il canale. Sia Slack sia Microsoft Teams offrono un'azione di aggiunta nota che apre una finestra con un menu a tendina **Note Type** — **Public Note** (pubblicata sulla pagina di stato) o **Private Note** (può leggerla solo chi può vedere l'incidente) — e una casella di testo **Note**, e scrive il risultato direttamente sull'incidente. Su un incidente privato non chiede alcun **Note Type** e aggiunge una nota privata: vedi [Gli incidenti privati accettano solo note private](#gli-incidenti-privati-accettano-solo-note-private).

Tre dettagli che vale la pena conoscere:

- **Protezione dai duplicati** — ogni nota registra il messaggio Slack da cui proviene (`postedFromSlackMessageId`, nel formato `channel_id:message_ts`), così più persone che reagiscono allo stesso messaggio producono una nota, non cinque.
- **Le note fanno eco** — pubblicare uno qualsiasi dei due tipi di nota invia anche un messaggio nel canale dell'incidente collegato, perché la voce di feed della nota viene creata con la notifica dell'area di lavoro attiva. Una nota pubblica in attesa di approvazione vi viene inviata una volta pubblicata: vedete [Approvazione delle note pubbliche](#approvazione-delle-note-pubbliche).
- **Pubblicata a nome di chi l'ha chiesta** — una nota dalla finestra o da una reazione viene pubblicata con i permessi OneUptime di quella persona, quindi serve il suo permesso di pubblicare quel tipo di nota sull'incidente. Quando viene rifiutata, le viene detto perché — in un messaggio diretto su Slack, e nella conversazione su Microsoft Teams (nel thread del messaggio, per una reazione) — e non viene pubblicato nulla.

## Quando una nota pubblica raggiunge davvero gli iscritti

Creare una nota pubblica con **Notifica gli iscritti alla pagina di stato** attiva non garantisce da solo che parta un'e-mail. La nota deve superare una catena di controlli, e ogni fallimento registra un motivo preciso invece di dare un errore:

```mermaid title="I controlli che una nota pubblica supera prima che gli iscritti ne siano informati"
flowchart TB
    note["Nota pubblica pubblicata"] --> box{"Casella Notifica attiva?"}
    box -->|No| skipped["Iscritti non avvisati"]
    box -->|Sì| incident{"Incidente sulle pagine di stato?"}
    incident -->|No| skipped
    incident -->|Sì| pages{"Pagina nell'ambito?"}
    pages -->|No| skipped
    pages -->|Sì| prefs{"Iscritto abbonato?"}
    prefs -->|Sì| sent["Messaggio inviato"]
```

1. **Notifica gli iscritti alla pagina di stato** deve essere attiva. Se non lo è, la nota viene marcata come saltata nel momento in cui viene creata. Parte disattivata sugli incidenti dichiarati senza avvisare gli iscritti.
2. La nota deve appartenere a un incidente che esiste ancora.
3. L'incidente deve avere almeno un monitor collegato — senza monitor non c'è alcuna risorsa della pagina di stato verso cui indirizzare la nota.
4. Il flag **Visibile sulla pagina di stato** (`isVisibleOnStatusPage`) dell'incidente deve essere true, e l'incidente non deve essere privato (`isPrivate`). Un incidente privato è nascosto da ogni pagina di stato, qualunque cosa dica il flag — vedete [Tenere un incidente fuori dalla pagina di stato](/docs/incidents/states-and-severities#tenere-un-incidente-fuori-dalla-pagina-di-stato).
5. Ogni pagina di stato che l'incidente raggiunge deve avere **Mostra incidenti** (`showIncidentsOnStatusPage`) attivo. Le pagine che raggiunge sono quelle che elencano i suoi monitor, ristrette alle pagine a cui l'incidente è limitato, se ce ne sono. Un incidente che non è limitato ad alcuna pagina salta le pagine che mostrano solo gli incidenti limitati a esse. Vedete [Una pagina di stato per pubblico](/docs/status-pages/one-status-page-per-audience).
6. Ogni iscritto deve rispettare le proprie preferenze — non essersi disiscritto, ed essere iscritto a questa risorsa e al tipo di evento `Incident` dove la pagina lascia scegliere agli iscritti.

> [!NOTE]
> **Le notifiche non sono istantanee.** L'attività che le invia gira una volta al minuto, quindi aspettatevi fino a circa un minuto tra il salvataggio della nota e la partenza della posta. È ciò che significa **Notifica agli iscritti a breve** su una nota, e **Sending Soon** sulle notifiche dell'incidente stesso.

L'intestazione di una nota pubblica segue tutto il percorso con un badge. Fateci clic sopra per il messaggio di stato della notifica, che dice che cosa è successo:

| Badge                          | Che cosa significa                                                                                                                                |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Iscritti non avvisati**   | Non è stato inviato nulla: la nota è stata pubblicata con **Notifica gli iscritti alla pagina di stato** non spuntata, oppure uno dei controlli sopra si è chiuso. Il motivo viene registrato. |
| **Notifica agli iscritti a breve** | In coda, in attesa della prossima esecuzione dell'attività di invio.                                                                              |
| **Notifica agli iscritti in corso**      | L'attività sta scorrendo l'elenco degli iscritti.                                                                                                 |
| **Iscritti avvisati**       | Il messaggio di ogni iscritto è stato inviato. Il messaggio di stato elenca, per pagina di stato, quanti ne sono partiti su ogni canale.            |
| **Notifica non riuscita**        | Non tutti gli iscritti l'hanno ricevuto, oppure l'attività si è fermata con un errore. Il messaggio di stato dice quale dei due.                  |

**Inviato significa inviato.** L'attività attende ogni messaggio: un'e-mail o un SMS conta come inviato non appena il server di posta o il fornitore di SMS l'ha preso in carico, e un messaggio Slack, Microsoft Teams o webhook non appena l'altra parte ha risposto. Un messaggio rifiutato, in errore o senza risposta entro 4 minuti conta come non riuscito, e un solo fallimento porta il badge a **Notifica non riuscita**; agli altri iscritti viene comunque inviato. Il messaggio di stato allora dice qualcosa come `Not every subscriber was sent this notification: 2 of 61 messages failed. Site 03: 41 email sent. Site 07: 16 email, 2 SMS sent; 2 email failed.` «Inviato» arriva fin dove OneUptime può vedere: un server di posta può ancora respingere un'e-mail in seguito.

:::details Pagine grandi e invii lunghi
Gli iscritti di una pagina di stato vengono scorsi finché non sono stati raggiunti tutti, e ci sono 20 messaggi in corso contemporaneamente. Il badge resta **Notifica agli iscritti in corso** fino ad allora, e un clic dice quanti messaggi sono stati inviati finora. Un invio il cui server si riavvia o smette di rispondere a metà prosegue da solo con gli iscritti che non l'hanno ancora ricevuto. Vedete [Iscritti e annunci](/docs/status-pages/subscribers#verificare-che-cosa-è-stato-inviato).
:::

### Inviare di nuovo la notifica di una nota

Fate clic sul badge di notifica di una nota per vedere che cosa è successo. Una nota la cui notifica è fallita offre **Riprova la notifica**, e una la cui notifica è partita offre **Invia di nuovo la notifica**. Entrambe chiedono prima conferma: la conferma elenca le pagine di stato che la nota raggiungerebbe adesso, con un numero «fino a» per canale, oppure dice che non raggiungerebbe nessuno, e spiega che cosa succede. Entrambe rimettono la nota in attesa, così la prossima esecuzione la prende. **Invia di nuovo la notifica** la invia a ogni pagina di stato che l'incidente raggiunge adesso, compresi gli iscritti che l'hanno già ricevuta. **Riprova la notifica** la invia solo agli iscritti che non l'hanno ancora ricevuta, a meno che tu non spunti **Inviarla di nuovo a tutti gli iscritti, compresi quelli che l'hanno già ricevuta**. Se avete cambiato le pagine a cui l'incidente è limitato da quando la nota è stata pubblicata, va alle pagine a cui è limitato adesso. Una nota pubblicata con **Notifica gli iscritti alla pagina di stato** non spuntata non offre né l'una né l'altra, perché non era mai destinata a essere inviata, e nessuna viene offerta mentre una notifica è ancora in coda o in invio. Le note pubbliche degli eventi di manutenzione e degli episodi di incidenti mantengono **Riprova la notifica** solo dopo un fallimento.

Inviare di nuovo la notifica di una nota dice a ogni iscritto ciò che dice la nota, proprio come la sua pubblicazione, quindi richiede il permesso di pubblicare note pubbliche che avvisano gli iscritti oltre al permesso di modificare le note pubbliche. Tramite l'API è lo stesso aggiornamento che fa la dashboard, riportando `subscriberNotificationStatusOnNoteCreated` a `Pending`; viene rifiutato per un chiamante senza quei permessi, per una nota pubblicata senza avvisare gli iscritti, e mentre la notifica della nota è in invio.

:::details Come riprende la notifica di creazione dell'incidente
La notifica di creazione dell'incidente tiene anche traccia delle pagine di stato a cui ha inviato completamente, e **Riprova** nella **Panoramica** dell'incidente le salta. Sulle altre pagine prosegue con gli iscritti che non l'hanno ancora ricevuta. La conferma di **Riprova** offre **Inviarla di nuovo a ogni pagina di stato, comprese le pagine già raggiunte**, che la trasforma in **Invia di nuovo a tutte le pagine**, e **Invia di nuovo** dopo un successo la invia di nuovo a ogni pagina. Vedete [Una pagina di stato per pubblico](/docs/status-pages/one-status-page-per-audience#aggiungere-pagine-di-stato).
:::

### Modificare una nota pubblica

**Modificare una nota pubblica avviene in silenzio, a meno che non lo chiediate.** Il modulo di modifica della nota ha una casella **Notifica gli iscritti di questo aggiornamento**, senza spunta ogni volta. Spuntatela per un cambiamento che gli iscritti devono conoscere e ricevono la nota modificata, segnata come aggiornamento; la nota mostra allora un secondo badge per l'aggiornamento accanto a quello originale, con il proprio **Riprova la notifica** dopo un fallimento:

| Badge dell'aggiornamento         | Che cosa significa                                  |
| -------------------------------- | --------------------------------------------------- |
| **Aggiornamento in coda**        | In attesa della prossima esecuzione dell'attività di invio. |
| **Invio dell'aggiornamento**     | L'attività sta scorrendo l'elenco degli iscritti.   |
| **Aggiornamento inviato**        | A ogni iscritto è stata inviata la nota modificata. |
| **Aggiornamento non riuscito**   | Non tutti gli iscritti l'hanno ricevuta.            |
| **Aggiornamento non inviato**    | Uno dei controlli sopra l'ha fermato.               |

Un aggiornamento inviato non viene offerto di nuovo: modificate la nota con la casella spuntata per inviare il testo più recente, oppure inviate di nuovo la nota stessa. Se la notifica originale non è ancora partita, non viene inviato un aggiornamento separato — l'originale porta con sé la modifica. Se è in invio proprio in quel momento, l'aggiornamento aspetta che finisca e poi parte. La casella e il **Riprova la notifica** dell'aggiornamento richiedono gli stessi permessi dell'invio di nuovo della notifica della nota; senza di essi potete comunque modificare la nota, senza avvisare nessuno. Vedete [Iscritti e annunci](/docs/status-pages/subscribers#avvisare-gli-iscritti-di-una-modifica).

Il messaggio che ricevono davvero gli iscritti viene generato da un modello per pagina di stato e per canale — e-mail, SMS, Slack e Microsoft Teams hanno ciascuno il proprio modello per l'evento **Nota dell'incidente creata**, con variabili per il nome e l'URL della pagina di stato, il link ai dettagli, le risorse interessate, la gravità e il titolo dell'incidente, il corpo della nota, le etichette dell'incidente, le sue pagine di stato interessate e i suoi campi personalizzati, e un link di disiscrizione per ogni iscritto. Anche i messaggi predefiniti di e-mail, Slack e Microsoft Teams elencano i campi personalizzati dell'incidente contrassegnati con **Includi nelle notifiche agli iscritti**, con i loro valori attuali. Vedete [Iscritti e annunci](/docs/status-pages/subscribers) per come si configurano quei modelli e quei canali.

## Approvazione delle note pubbliche

Un progetto può far approvare le sue note pubbliche prima che i clienti le leggano, così che qualcuno controlli un aggiornamento, per esempio su una violazione di sicurezza, prima che esca. L'approvazione è disattivata finché un Proprietario del progetto o un Amministratore del progetto non la attiva e sceglie chi approva: in **Incidenti → Impostazioni → Modelli e note → Approvazione delle note pubbliche** per gli incidenti e gli episodi di incidente, e in **Manutenzione programmata → Impostazioni → Approvazione delle note pubbliche** per gli eventi di manutenzione. Vedete [Approvazione delle note pubbliche](/docs/incidents/settings#approvazione-delle-note-pubbliche).

Finché è attiva, l'editor dice che la nota viene pubblicata una volta approvata e nomina chi la approva, e **Pubblica aggiornamento** diventa **Invia per l'approvazione**. La nota viene salvata con il badge **In attesa di approvazione** e mostra sotto chi può approvarla e, se i passaggi sono più d'uno, quale attende. Finché non è approvata, una nota:

- non compare in nessuna pagina di stato, né in nessuno dei loro feed RSS e Atom;
- non avvisa nessun iscritto: la sua notifica parte quando viene pubblicata, se **Avvisa gli iscritti della pagina di stato** era selezionato. Vedete [Note pubbliche in attesa di approvazione](/docs/status-pages/subscribers#note-pubbliche-in-attesa-di-approvazione);
- non viene pubblicata nei canali Slack, Microsoft Teams, Mattermost o Matrix dell'incidente, e i suoi proprietari ne vengono informati solo quando viene pubblicata;
- non avvia nessun flusso di lavoro e resta fuori da ciò che legge OneUptime AI, quindi non compare mai in una nota redatta;
- mostra le sue immagini solo ai membri del progetto.

Ogni nuova nota pubblica attende, ovunque venga scritta: nella dashboard, tramite l'API, da un flusso di lavoro o da OneUptime AI, da Slack, Microsoft Teams o Mattermost, con il promemoria di una regola SLA o con un cambio di stato.

**Approvare e rifiutare.** Le persone che nomina il passaggio atteso da una nota, e i membri dei team che nomina, vedono **Approva** e **Rifiuta** sulla nota, e vengono avvisati che attende tramite le impostazioni di notifica che hanno scelto: vedete [Approvazione delle note pubbliche](/docs/notifications/notification-settings#approvazione-delle-note-pubbliche). All'ultimo passaggio **Approva** diventa **Approva e pubblica**, e la nota viene pubblicata subito, con la data del momento in cui viene pubblicata, a meno che il suo orario non sia stato scelto quando è stata scritta. Una volta pubblicata, porta il badge **Approvato** e una riga che nomina chi l'ha approvata, e la sua voce nel feed e il suo messaggio nei canali dell'incidente terminano con gli stessi nomi. **Rifiuta** chiede **Perché la rifiuti?**, e chi ha scritto la nota vede il motivo. Nessuno approva o rifiuta una nota che ha inviato, nessuno approva due passaggi della stessa nota, e una chiave API non approva nulla: chi approva è una persona.

**Inviarla di nuovo.** Una nota rifiutata resta fuori dalle pagine di stato, contrassegnata come **Rifiutato**. Chi può modificarla può cambiarla, o inviarla così com'è con **Invia di nuovo per l'approvazione**; in entrambi i casi la sua approvazione riparte dal primo passaggio. Anche modificare una nota ancora in attesa fa ripartire la sua approvazione: un'approvazione riguarda le parole che le sono state sottoposte.

**Modificare una nota pubblicata.** Anche una modifica attende. Il modulo di modifica lo dice, e **Invia la modifica per l'approvazione** la salva. Le pagine di stato continuano a mostrare la nota com'è stata approvata, la nota mostra la modifica sotto **Modifica proposta**, contrassegnata come **Modifica in attesa di approvazione** o, una volta rifiutata, **Modifica rifiutata**, e **Ritira la modifica** la scarta. I file di una nota pubblicata non possono cambiare finché l'approvazione è attiva: pubblicate invece una nuova nota con i file. Una modifica inviata mentre qualcuno decide sulla nota non viene salvata: aggiornate la pagina e rifatela.

**Disattivare l'approvazione.** Da quel momento le nuove note vengono pubblicate appena inserite. Una nota che era ancora in attesa, o che è stata rifiutata, offre **Pubblica ora** a chi può modificarla, che la pubblica così com'è, senza approvazione, e il feed lo segnala.

**Da Slack, Microsoft Teams e Mattermost.** Il modulo per aggiungere una nota dice che una nota pubblica viene pubblicata sulla pagina di stato una volta approvata. Chi ne invia una viene informato che è stata inviata per l'approvazione e chi attende: in un messaggio che vede solo lui in Slack e Mattermost, e nella conversazione in Microsoft Teams. Una nota salvata da una reazione 📣 o 📢 dice lo stesso nella sua conferma. Il canale viene a sapere della nota quando viene pubblicata.

**Approvare da Slack, Microsoft Teams e Mattermost.** Gli approvatori che attivano Slack, Microsoft Teams o Mattermost per **Approvazione delle note pubbliche** in **Impostazioni utente → Impostazioni notifiche** ricevono lì la nota, in un messaggio diretto di OneUptime: chi l'ha inviata, il passaggio che attende e i pulsanti per approvarla, rifiutarla o aprirla in OneUptime. Un clic decide come l'account OneUptime a cui è collegato il loro account di chat, con le stesse regole dei pulsanti della nota, e anche lì un rifiuto richiede un motivo. Solo loro vedono la risposta. Se qualcun altro ha deciso prima, o la nota o i suoi passaggi sono cambiati dopo l'invio del messaggio, non viene deciso nulla e la risposta dice che cosa è successo. Una volta decisa la nota, il messaggio di ogni approvatore che la riguarda cambia per dire che cosa è successo, e mantiene solo il suo link a OneUptime. Quando i passaggi di approvazione cambiano mentre attende, i messaggi su un passaggio che non attende più cambiano allo stesso modo, e così il messaggio di chiunque il suo passaggio non interpelli più; le persone che attende ora ricevono un messaggio proprio, con i pulsanti. Vedi [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams) e [Mattermost](/docs/workspace-connections/mattermost).

Il feed registra ogni passaggio come una voce `PublicNoteApproval`: una nota inviata per l'approvazione, approvata o rifiutata, una modifica ritirata o una nota pubblicata senza approvazione. Queste voci non vengono pubblicate nei canali di chat; la nota pubblicata sì.

## Il feed dell'incidente

La scheda **Feed dell'incidente** si trova in fondo alla colonna sinistra della pagina **Panoramica** dell'incidente. È la storia dell'incidente come una cronologia. Ogni giorno ha un'intestazione con la sua data, dice quando è oggi o ieri e indica il fuso orario degli orari: quello delle tue impostazioni utente o, altrimenti, quello del tuo browser. Ogni voce mostra l'ora in cui è avvenuta, a meno che la voce sopra non sia avvenuta nello stesso minuto, e per l'ultima ora anche quanto tempo fa; passa il mouse sull'ora per vedere data e ora complete. Accanto all'ora ci sono l'icona del tipo di voce e una frase che inizia con l'avatar e il nome di chi l'ha causata. Ciò che qualcuno ha scritto, come una nota o una causa principale, è messo a parte in una scheda sotto quella frase. Tre o più voci dello stesso tipo di seguito entro cinque minuti, come aggiornamenti di reperibilità, notifiche ai proprietari o agli iscritti o regole eseguite, si raccolgono sotto la prima, dietro un pulsante che mostra le altre. Per impostazione predefinita, le voci più recenti sono in alto.

Alcune voci portano dettagli in più — una notifica ai proprietari nomina, ad esempio, i proprietari che ha raggiunto e quelli che non ha raggiunto, con il motivo, e una notifica agli iscritti elenca ogni pagina di stato a cui è andata, con il numero di messaggi inviati e non riusciti su ogni canale e l'oggetto con cui è partita la sua e-mail, seguito, quando ne ha inviati, dai valori dei campi personalizzati che ha messo in un messaggio, sotto **Custom fields sent**. Questi dettagli si aprono sotto la voce: **Mostra proprietari** su una notifica ai proprietari, **Mostra il rapporto completo** sulla causa principale pubblicata da un'indagine IA e **Mostra dettagli** sulle altre. **Nascondi dettagli** li richiude.

Una nota si scrive in cima alla scheda, nell'editor delle pagine delle note, così l'incidente e la sua cronologia restano in vista mentre scrivete:

- **Scrivi una nota privata…** — l'editor della pagina **Note private**, che si apre dalla riga con questo testo: scrivete la nota, poi **Aggiungi nota**.
- **Aggiungi nota pubblica** — l'editor della pagina **Note pubbliche**, che si apre accanto a quella riga o con **Pubblica aggiornamento** in cima alla pagina: scrivete la nota, poi **Pubblica aggiornamento**. I modelli, **Bozza con IA**, gli allegati, **Avvisa gli iscritti della pagina di stato** con chi raggiungerà, e **Anteprima** sono tutti lì. La nota viene pubblicata adesso; per retrodatarla, scegliete **Pubblicata ora**.

L'editor aperto dice sempre quale delle due state scrivendo. **Privato** e **Pubblico** trasformano ciò che avete scritto nell'altro tipo, a meno che non abbiate già iniziato una nota di quel tipo: in tal caso portano a quella bozza, e il vostro testo resta dov'era. A chi può scrivere un solo tipo viene offerto quello. Per chi non può scriverne nessuno, **Pubblica aggiornamento** è bloccato, con il nome del permesso mancante. Dopo la pubblicazione di una nota l'editor si richiude e il feed la mostra.

L'intestazione della scheda ha anche un menu **Azioni** per agire senza lasciare la cronologia:

- **Esegui runbook** — avvia un [runbook](/docs/runbooks/index) su questo incidente.
- **Esegui policy di reperibilità** — avvisa una o più policy su richiesta. Ogni policy che scegli avvisa le sue persone finché una di loro non risponde o l'incidente non viene risolto, anche se qualcuno ha già riconosciuto l'incidente. Su un incidente risolto è disattivata, e le policy archiviate, che non avvisano nessuno, non vengono proposte. Attiva **Chiamali come osservatori** per tenere invece informate le persone delle policy: la loro risposta dice solo che hanno visto la chiamata, e l'incidente non viene riconosciuto.

Tutto il resto si trova dietro il pulsante **⋯** accanto, lo stesso pulsante **Altre opzioni** che ha l'intestazione della scheda di una tabella, così l'intestazione mostra il minor numero possibile di pulsanti:

- **Prima i più recenti** / **Prima i meno recenti** — l'ordine in cui si legge il feed. Un segno di spunta indica quello in uso, e il vostro browser ricorda la scelta per il feed di ogni incidente.
- **Filtra per tipo di evento** — una finestra che elenca i tipi di evento del feed, ciascuno con l'icona che portano le sue voci, e una casella di ricerca quando l'elenco è lungo. Spuntate quelli da mostrare e scegliete **Applica filtri**; senza nulla di spuntato, vengono mostrati tutti i tipi di evento. Mentre il feed è filtrato, un riquadro sopra di esso dice quanti tipi di evento mostra, con un'etichetta per ciascuno, **Modifica filtri** e **Cancella filtri**. Il filtro non viene salvato: lasciate l'incidente e il suo feed mostra di nuovo tutto.
- **Aggiorna** — ricarica il feed.

> [!NOTE]
> **Il feed è in sola aggiunta, e non è il vostro registro di audit.** L'API permette di creare e leggere le voci del feed ma non di modificarle né eliminarle, così nessuno può riscrivere di nascosto la storia di un incidente. Non è nemmeno permanente: nelle installazioni a pagamento, le righe del feed più vecchie di tre anni vengono rimosse. Per una traccia duratura di chi ha cambiato che cosa, usate **Avanzato → Log di audit** nel menu laterale dell'incidente.

## Che cosa registra il feed

Le voci del feed vengono scritte dal servizio degli incidenti stesso, da entrambi i servizi delle note, dalla cronologia degli stati, dai cambi di proprietari e membri, dal collegamento e scollegamento degli avvisi, dai motori di regole, dall'esecuzione della reperibilità, dalle esecuzioni di indagine e di post-mortem dell'IA, e dalle attività pianificate di notifica. I tipi di evento coprono:

- **L'incidente stesso** — `IncidentCreated`, `IncidentUpdated`, `IncidentStateChanged`. Una voce `IncidentUpdated` registra che cosa ha cambiato una modifica: il titolo, la descrizione, la causa principale, le note di rimedio, le etichette, la gravità, i monitor e lo stato messo su di essi, e le pagine di stato aggiunte all'ambito dell'incidente o tolte da esso. Ha una riga per ogni valore cambiato e nessuna per un valore salvato così com'era, quindi salvare una scheda senza aver cambiato nulla, o un client API o un flusso di lavoro che riscrive l'incidente così com'è, non aggiunge alcuna voce. Un testo che si legge uguale è lo stesso (a parte i ritorni a capo e gli spazi attorno), e le etichette sono le stesse se formano lo stesso insieme in qualsiasi ordine; un valore cancellato si legge come rimosso, e togliere tutte le etichette come «All labels removed.». Le voci **Alert updated** di un avviso funzionano allo stesso modo.
- **Note e resoconti** — `PublicNote`, `PublicNoteApproval`, `PrivateNote`, `RootCause`, `RemediationNotes`, `PostmortemNote`. Una voce `PostmortemNote` viene scritta quando cambia la nota del post-mortem, non ogni volta che il post-mortem viene salvato.
- **Persone** — `OwnerUserAdded`, `OwnerTeamAdded`, `OwnerUserRemoved`, `OwnerTeamRemoved`, `IncidentMemberAdded`, `IncidentMemberRemoved` e `ChannelMemberAdded`, mostrato come **Membro aggiunto al canale**, per qualcuno aggiunto al canale Slack, Mattermost o Matrix dell'incidente dalla sua pagina. Vedete [Chi è nel canale di un record](/docs/workspace-connections/slack#chi-è-nel-canale-di-un-record).
- **Avvisi collegati** — `AlertLinked` e `AlertUnlinked`, mostrati come **Avviso collegato** e **Avviso scollegato**.
- **Notifiche** — `OwnerNotificationSent`, `SubscriberNotificationSent`, `OnCallPolicy`, `OnCallNotification`.
- **Automazione** — `LabelRuleExecuted`, `OwnerRuleExecuted`, `PrivacyRuleExecuted`, `OnCallRuleExecuted`, `AutoRemediation` e `EpisodeNotOpened`, mostrato come **Episodio non aperto**, quando una regola di raggruppamento corrispondeva all'incidente ma non è riuscita ad aprirgli un episodio: la voce dice perché, e l'incidente non è in nessun episodio finché non lo aggiungete a uno.
- **Videochiamate** — `VideoCallStarted`, `VideoCallFailed`, `VideoCallTranscriptAdded`, `VideoCallTranscriptRemoved` e `VideoCallSummary`: una chiamata avviata per l'incidente, con il suo link di accesso, il motivo per cui un fornitore non è riuscito ad avviarne una, la trascrizione di una chiamata, aggiunta da qualcuno, letta dal suo fornitore o rimossa, o ciò che OneUptime AI vi ha letto, che viene pubblicato anche nei canali dell'incidente. Vedete [Videochiamate](/docs/workspace-connections/video-calls).

Le voci di reperibilità dicono com'è andato ogni avviso. La voce di un avviso viene scritta mentre le sue notifiche vengono inviate, prima che OneUptime sappia se arrivano, e nomina i canali da cui stanno partendo: «On-call policy Payments is paging Nitin Kumar via push notification and email at Level 1 of 3.» Una notifica che il «Come contattarmi» della persona invia più tardi, come una chiamata dieci minuti dopo, ha una voce propria («… is paging Nitin Kumar again via phone call …»), e così una che non è stato possibile inviare («… could not page Nitin Kumar via email …»). E così anche una chiamata a cui la persona non ha risposto, appena Twilio comunica che ha squillato a vuoto o ha trovato la linea occupata: «Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3.» Una chiamata a cui ha risposto la segreteria telefonica conta anch'essa come senza risposta, e la sua voce dice se è stato lasciato un messaggio: «… It went to voicemail, and a message was left.» Ogni canale viene nominato una volta per avviso, quindi un push che si ripete finché qualcuno risponde non aggiunge una riga ogni minuto. Una risposta nomina la notifica da cui è arrivata: «Nitin Kumar acknowledged the page from on-call policy Payments at Level 1 of 3 via phone call.» Un avviso confermato in un altro modo, per esempio in OneUptime stesso o nell'app OneUptime On-Call, non nomina alcun canale. Il feed non dice mai perché non è stato possibile inviare una notifica, perché il motivo di un provider può contenere un numero di telefono o un indirizzo email: i **Log di notifica** dell'incidente e i **Log di reperibilità** della persona mostrano il perché.

Ogni tipo ha la propria icona, così potete scorrere un feed lungo e individuare i cambi di stato in mezzo alle chiacchiere. L'analisi della causa principale generata dall'IA è contrassegnata in modo distinto e visualizzata in una modalità Markdown ristretta. La voce **Incidente creato**, la voce che registra un nuovo titolo e le voci di ingresso o uscita da un episodio mostrano un titolo esattamente come è stato digitato: vi fanno l'escape di `\`, `[`, `]`, `*`, `_`, `~`, dei backtick e di \<, così un titolo non può diventare un'immagine, HTML grezzo, una menzione Slack come \<!here\>, un link il cui testo nasconde dove porta, né grassetto, corsivo o codice. Un indirizzo in un titolo viene comunque mostrato come link a quello stesso indirizzo.

Ogni voce nomina chi ha fatto la modifica: la persona, con la sua foto, oppure, per una modifica fatta con una chiave API del progetto, come un incidente che Jira Automation crea tramite l'API o una nota che pubblica uno script, la chiave, con il nome che aveva allora e contrassegnata come **Chiave API**, come la chiama il log di audit. Una modifica fatta da OneUptime stesso, tramite una regola o un'attività di notifica, non nomina nessuno. Il suo messaggio nei canali Slack e Microsoft Teams dell'incidente si apre con la stessa persona o la stessa chiave, mai con la persona di cui parla la voce; chi ha collegato lì il proprio account è nominato come lo conosce quel workspace. Quando un flusso di lavoro o un monitor dà un ruolo a qualcuno, la voce nomina il flusso di lavoro o il monitor, e chi si dà un ruolo da solo risulta come chi lo ha preso. Il nome di ogni persona porta alla sua pagina in **Utenti**.

Anche il collegamento di un avviso viene registrato sull'avviso. Gli avvisi hanno un proprio feed, dove lo stesso cambiamento compare come **Collegato a un incidente** (`LinkedToIncident`) o **Scollegato da un incidente** (`UnlinkedFromIncident`), nominando l'incidente. Solo le voci **Avviso collegato** e **Avviso scollegato** dell'incidente vengono pubblicate in Slack e Microsoft Teams, così ogni collegamento viene annunciato una volta. Un incidente dichiarato dagli avvisi riceve un'unica voce **Avviso collegato** che li elenca tutti invece di una per avviso, e il titolo di un avviso o di un incidente privato viene omesso dalla voce dell'altro lato. Vedete [Avvisi collegati](/docs/incidents/linked-alerts).

I feed rispettano la privacy degli incidenti: per gli incidenti privati, le letture del feed vengono filtrate allo stesso modo dell'incidente.

## Proprietari

I proprietari sono le persone e i team responsabili di un incidente. Sono il destinatario delle notifiche di tutto ciò che gli accade — e sono il motivo per cui un incidente non passa inosservato mentre tutti pensano che se ne stia occupando qualcun altro.

Aprite **Team → Proprietari** nel menu laterale dell'incidente. La scheda **Proprietari** mostra un badge con il conteggio e descrive i proprietari come le persone e i team responsabili di questo incidente che vengono avvisati dei cambiamenti, con un conteggio come «2 people · 1 team». I proprietari compaiono come avatar sovrapposti; passare il mouse su uno mostra l'e-mail della persona o indica che la voce è un **Team**. Anche la **Panoramica** dell'incidente indica i suoi proprietari nell'intestazione, prima i team: fino a tre, poi un link agli altri in questa pagina. Finché l'incidente è aperto, **Aggiungi** sotto di loro apre, direttamente nell'intestazione, lo stesso elenco di **Aggiungi proprietario** in questa pagina: fate clic su una persona o un team per renderlo proprietario; l'intestazione lo indica subito e l'elenco resta aperto per il successivo. Finché un incidente aperto non ha proprietari, al loro posto c'è **Aggiungi**, che apre lo stesso elenco; uno risolto mostra **Nessuno**.

- Fate clic su **Aggiungi proprietario** per aprire un selettore con una casella di ricerca di persone o team.
- Fate clic sul controllo di rimozione di un avatar per aprire la conferma **Rimuovi proprietario**, poi su **Rimuovi**.
- Quando non ci sono ancora proprietari, la scheda lo dice e vi invita ad aggiungere un collega o un team perché vengano avvisati dei cambiamenti.

Gli utenti proprietari e i team proprietari sono record separati — aggiungere un team rende ogni membro di quel team proprietario ai fini delle notifiche senza elencarli uno per uno. Tramite l'API sono `/api/incident-owner-user` e `/api/incident-owner-team`.

Solo i team e i membri del vostro progetto possono essere proprietari. Il selettore offre solo loro, e i proprietari aggiunti tramite l'API, Terraform o un flusso di lavoro sono soggetti alla stessa regola: un team di un altro progetto, o qualcuno che non è membro del progetto, viene rifiutato.

## Come vengono assegnati i proprietari

Ci sono cinque strade per entrare nell'elenco dei proprietari:

- **Alla dichiarazione** — la persona che dichiara un incidente ne diventa proprietaria, e **Proprietari**, sotto **Altri campi** in **Dichiara incidente**, ne aggiunge altri: ogni team di cui è membro è a un clic, sotto il campo. Vedete [Chi ne sarà proprietario](/docs/incidents/declaring-incidents#chi-ne-sarà-proprietario).
- **Da un modello di incidente** — i modelli portano un campo **Proprietari**: le persone e i team proprietari dell'incidente, che verranno avvisati quando viene creato o aggiornato, scelti dallo stesso elenco di **Aggiungi proprietario**. Creare un incidente dal modello li precompila, e vengono aggiunti prima che siano creati i canali Slack e Microsoft Teams dell'incidente, così una regola di notifica che chiede chi è il proprietario dell'incidente corrisponde a loro, e una che invita i proprietari degli incidenti in un nuovo canale invita anche loro. La dashboard, e il passaggio **Crea: Incidente (un record)** di un flusso di lavoro con un **Modello di incidente** scelto, li aggiungono senza la notifica «siete stati aggiunti»; un [modulo](/docs/forms/on-submit) con un modello li avvisa, e trattiene la notifica **Incidente creato** dell'incidente finché non vengono aggiunti. Vedete [Dichiarare un incidente](/docs/incidents/declaring-incidents).
- **Dalle regole dei proprietari degli incidenti** — le regole corrispondenti aggiungono proprietari automaticamente al momento della creazione, e di nuovo quando cambiano la gravità o le etichette dell'incidente.
- **Alla creazione tramite l'API** — gli utenti e i team proprietari passati con la chiamata di creazione vengono aggiunti allo stesso modo, prima che siano creati i canali, e senza la notifica «siete stati aggiunti».
- **A mano** — il controllo **Aggiungi proprietario** della pagina **Proprietari**, in qualsiasi momento dell'incidente, oppure **Aggiungi** sotto i proprietari nell'intestazione della **Panoramica** finché è aperto.

Aggiungere due volte la stessa persona non è un problema; i proprietari già assegnati non vengono duplicati.

## Regole dei proprietari degli incidenti

Le **Regole dei proprietari degli incidenti** assegnano automaticamente utenti e team proprietari quando vengono creati incidenti che corrispondono — lo strato di instradamento grazie al quale un incidente del database arriva al team del database senza che nessuno ci pensi. Le trovate in **Incidenti → Regole → Regole del proprietario**, con il resto dell'automazione degli incidenti trattata in [Impostazioni e automazione degli incidenti](/docs/incidents/settings).

Il modulo della regola ha due passaggi — **Corrispondenza**, le condizioni che un incidente deve soddisfare, poi **Proprietari**, ciò che la regola aggiunge:

- **Proprietari** — **Aggiungi proprietario** apre un unico elenco di persone e team; fate clic su ciascuno per aggiungerlo, e togliete una scelta con la **×** della sua etichetta. Quando la regola corrisponde, ogni persona e ogni team scelti vengono aggiunti come proprietari, e i proprietari già assegnati non vengono duplicati.
- **Eredita proprietari**, ripiegato sotto **Proprietari** — assegna proprietari da entità correlate invece di nominarli. **Eredita proprietari dai monitor** rende ogni proprietario dei monitor dell'incidente proprietario dell'incidente, e **Eredita proprietari dagli host**, **Eredita proprietari dai cluster Kubernetes**, **Eredita proprietari dagli host Docker**, **Inherit Owners From Podman Hosts** ed **Eredita proprietari dai servizi** fanno lo stesso per quelle risorse. Per ultimo nella sezione, **Team del creatore** elenca dei team: se la persona che dichiara un incidente corrispondente fa parte di uno di essi, anche quel team diventa proprietario. Vedete [Il team del creatore](/docs/configuration/label-and-owner-rules#il-team-del-creatore).

Una nuova regola deve aggiungere qualcuno: scegliete almeno un proprietario, attivate un interruttore di **Eredita proprietari**, oppure aggiungete un team in **Team del creatore**. Anche l'API e Terraform rifiutano una nuova regola che non aggiunge nessuno. Il suo **Nome** viene compilato a partire dai proprietari che scegliete — oppure, per una regola che eredita soltanto, dai suoi interruttori (_Eredita proprietari da: monitor_) — finché non digitate un nome vostro. Modificare una regola non pretende mai dei proprietari, così una regola più vecchia che non aggiunge nulla si può ancora rinominare o disattivare; l'elenco la contrassegna con **Non aggiunge nulla**. Vedete [Regole per etichette e proprietari](/docs/configuration/label-and-owner-rules).

**Notifica ai proprietari**, sotto **Altri campi**, stabilisce se le persone vengono informate. Lasciatelo attivo per un vero instradamento; disattivatelo per aggiungere proprietari in silenzio — utile quando una regola è una comodità di registrazione più che un avviso.

Ogni esecuzione di una regola viene scritta nel feed dell'incidente, così potete sempre sapere se una persona è stata aggiunta da una regola o da un essere umano.

Le regole vengono eseguite quando un incidente viene dichiarato, e di nuovo ogni volta che la sua gravità o le sue etichette cambiano mentre è aperto. Un incidente la cui gravità viene alzata a un livello a cui corrisponde una regola, o che riceve un'etichetta a cui ne corrisponde una, riceve in quel momento i proprietari di quella regola, avvisati come dice la regola, e il suo feed dice che la regola ora gli corrisponde, e perché: così un team prende in carico un incidente appena si scopre che riguarda tutta l'organizzazione. I proprietari non vengono mai rimossi quando l'incidente smette di corrispondere.

## Di che cosa vengono avvisati i proprietari

Cinque attività avvisano i proprietari, ciascuna eseguita una volta al minuto:

| Notifica                          | Quando                                                       | Oggetto dell'e-mail                                            |
| --------------------------------- | ------------------------------------------------------------ | -------------------------------------------------------------- |
| **Incidente creato**              | Circa un minuto dopo la dichiarazione dell'incidente.        | `[New Incident {number}] - {title}`                            |
| **È stata pubblicata una nota**   | Viene pubblicata una nota pubblica *o* privata.              | `[Update Incident {number}] - {title}`                         |
| **Lo stato è cambiato**           | L'incidente passa a un altro stato.                          | `[{State} Incident {number}] - {title}`                        |
| **Siete stati aggiunti**          | Venite aggiunti come proprietari.                            | `You have been added as the owner of Incident {number} - {title}` |
| **Ancora non risolto**            | Un promemoria, guidato dall'ora del prossimo promemoria dell'incidente. | `[Reminder] Incident {number} is still {state} - {title}` |

Ogni notifica parte sui canali che la persona ha attivato in **Impostazioni utente → Impostazioni notifiche** — e-mail, SMS, chiamata vocale, push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost o webhook — che decidono che cosa viene davvero inviato. Ogni destinatario può disattivare ciascuna singolarmente — le impostazioni per utente sono formulate come l'invio delle notifiche di incidente creato, nota pubblicata, stato cambiato, proprietario aggiunto, membro assegnato e promemoria di incidente ancora aperto. Chi vuole solo una chiamata per i cambi di stato può avere esattamente questo. Vedete [Stati e gravità degli incidenti](/docs/incidents/states-and-severities) per che cosa significa un cambio di stato. Se OneUptime si ferma mentre sta inviando una notifica, le persone a cui non era ancora arrivato la ricevono quando OneUptime torna, qualche minuto dopo, e nessuno la riceve due volte.

**Gli incidenti senza proprietari non restano muti.** Se un incidente non ha alcun proprietario, le attività di notifica ripiegano sui Proprietari del progetto, così nulla va perso. La notifica **Incidente creato** attende prima i proprietari dell'incidente: parte circa un minuto dopo la dichiarazione dell'incidente, verso tutti i proprietari che ha a quel punto, compresi quelli che uno script, un flusso di lavoro o l'API aggiunge subito dopo averlo creato, e verso i Proprietari del progetto solo se non ne ha ancora nessuno. Chi è già stato raggiunto dalla chiamata di reperibilità dell'incidente non viene avvisato di nuovo. Se OneUptime si riavvia mentre l'incidente viene dichiarato, la notifica parte comunque, al massimo con qualche minuto di ritardo.

**Il feed dice in seguito chi è stato avvisato.** Sotto **Mostra proprietari**, la voce della notifica nomina i proprietari che ha raggiunto e quelli che non ha raggiunto, con il motivo, ad esempio che la notifica è disattivata nelle loro impostazioni. Quando non ha raggiunto nessuno, la voce lo dice. Una notifica disattivata per impostazione predefinita, come quella di una nota, non lascia alcuna voce finché nessun proprietario l'ha attivata. La scheda **Chi è stato avvisato** nella **Panoramica** dice su quale canale ciascuno è stato avvisato e che cosa non è riuscito.

## Passaggi successivi

:::cards
- [Impostazioni e automazione degli incidenti](/docs/incidents/settings): Regole del proprietario, modelli di note e il resto dell'automazione.
- [Iscritti e annunci](/docs/status-pages/subscribers): Dove finiscono le note pubbliche e chi le riceve.
- [Una pagina di stato per pubblico](/docs/status-pages/one-status-page-per-audience): Quali pagine di stato raggiungono le note di un incidente.
- [Stati e gravità degli incidenti](/docs/incidents/states-and-severities): La macchina a stati che alimenta metà del feed.
:::
