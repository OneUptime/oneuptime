# Utenti, team e autorizzazioni

Tutto in OneUptime vive all'interno di un **progetto**. Chi può fare cosa in quel progetto dipende da tre cose: gli **utenti** che ne fanno parte, i **team** a cui appartengono e le **autorizzazioni** concesse a quei team.

> [!IMPORTANT]
> **Gli utenti non detengono mai autorizzazioni direttamente.** L'accesso di un utente è l'unione delle autorizzazioni di tutti i team a cui appartiene in quel progetto. Per cambiare ciò che qualcuno può fare, cambiate la sua appartenenza a un team o le autorizzazioni di quel team.

I **proprietari** sono un concetto a parte. Un proprietario è chi è responsabile di una risorsa specifica: un monitor, un incidente, una dashboard. I proprietari ricevono notifiche sulle loro risorse, e le autorizzazioni possono essere ristrette, se lo volete, a «solo le cose che possiedo».

## Come funziona l'accesso

```mermaid title="Come ottengono accesso una persona e una chiave API"
flowchart TB
    User["Un utente<br/>(un account)"]
    subgraph Project["Un progetto"]
        direction TB
        Key["Una chiave API"]
        Team["Team"]
        Allow["Autorizzazioni<br/>concesse,<br/>ciascuna con<br/>un ambito:<br/>Tutti, Possedute<br/>o Etichette"]
        Block["Autorizzazioni<br/>bloccate,<br/>che vincono<br/>sempre"]
        KeyRules["Le autorizzazioni<br/>concesse<br/>e bloccate<br/>della chiave"]
        Resources["Monitor,<br/>incidenti,<br/>pagine di<br/>stato e altro"]
    end
    User -->|"membro di"| Team
    Team --> Allow
    Team --> Block
    Key --> KeyRules
    Allow -->|"raggiungono"| Resources
    KeyRules -->|"raggiungono"| Resources
    Block -.->|"tolgono"| Resources
    Allow ~~~ Block
```

| Concetto | Che cos'è |
| --- | --- |
| Utente | Un singolo account OneUptime. Un accesso, un numero qualsiasi di progetti. |
| Progetto | Il confine del tenant. Monitor, incidenti, team e dati appartengono a un solo progetto. |
| Team | Un gruppo con nome all'interno di un progetto che porta le autorizzazioni. |
| Membro del team | Un utente invitato in un team che ha accettato. |
| Autorizzazione | Una singola capacità, ad es. `CreateProjectMonitor`, o un ruolo che ne raggruppa molte, ad es. `MonitorAdmin`. |
| Ruolo personalizzato | Un insieme di autorizzazioni a cui date un nome una volta e che assegnate a team e chiavi API. |
| Ambito | Fin dove arriva un'autorizzazione concessa: tutte le risorse, solo quelle possedute o solo quelle etichettate. |
| Proprietario | Un utente o un team indicato come responsabile di una risorsa specifica. |
| Etichetta | Un'etichetta che mettete sulle risorse, usata per restringere le autorizzazioni e per organizzare. |

## Utenti

Un account utente è globale per l'istanza OneUptime: lo stesso accesso funziona in tutti i progetti in cui l'utente è stato invitato.

Un utente è «in» un progetto quando è membro di **almeno un team** al suo interno. Non esiste un passaggio separato «aggiungi utente al progetto»: invitare qualcuno in un progetto significa invitarlo in un team.

:::steps
1. Aprite **Utenti** dal menu **Prodotti**, sotto **Impostazioni**, e fate clic su **Invita utente**. L'elenco mostra tutte le persone del progetto e lo stato del loro invito.
2. Inserite la sua **E-mail**. A chi non ha ancora un account OneUptime viene chiesto anche un **Nome**.
3. Scegliete il suo **Team**, che decide cosa può fare, e fate clic su **Invita**.
4. La persona accetta dalla campanella in alto a destra, su **Inviti al progetto**, e da quel momento fa parte del progetto.
:::

- Gli inviti creano un membro del team in attesa. L'utente conta come membro del progetto — e ottiene una qualsiasi autorizzazione — **solo dopo aver accettato l'invito.** Su un server self-hosted che [aggiunge persone senza invito](/docs/permissions/inviting-people#aggiungere-persone-senza-invito), conta come tale da subito.
- **Invita utente** parte dal team dei membri del progetto: il team che detiene `ProjectMember` per l'intero progetto, cioè **Members** se non l'avete rinominato. Scegliete un altro team per dare alla persona più o meno accesso. Non è selezionato nulla quando voi stessi non potreste invitare in quel team — invitare qualcuno gli trasmette le autorizzazioni del team, e potete trasmettere solo autorizzazioni che detenete — o quando il progetto non ha un team del genere. La dashboard di amministrazione parte dallo stesso team ovunque un amministratore dell'istanza aggiunga qualcuno a un progetto: **Invita utente** su un progetto, **Aggiungi al progetto** su un utente e su più utenti insieme, e i progetti collegati a un [provider SSO globale](/docs/identity/global-sso).
- Rimuovere un utente da tutti i team di un progetto gli toglie l'accesso a quel progetto, dalla sua richiesta successiva, anche mentre ha effettuato l'accesso. Il suo account e i suoi altri progetti non ne risentono. Viene tolto dalle pianificazioni di reperibilità, dalle regole di escalation e dalle sostituzioni del progetto, dai ruoli dei suoi incidenti ed episodi aperti e dai proprietari delle sue risorse; gli incidenti risolti conservano la traccia di chi li possedeva e li ha gestiti.
- In un'installazione self-hosted, togliere a qualcuno l'accesso da amministratore principale nell'Admin Dashboard glielo toglie dalla sua richiesta successiva, anche mentre ha effettuato l'accesso. Resta connesso e conserva i progetti di cui è membro.
- Chi lascia un progetto smette di riceverne le notifiche. I suoi metodi, regole e impostazioni di notifica per il progetto vengono rimossi insieme all'ultimo team — email, SMS, chiamata, WhatsApp, Telegram, push, webhook, Slack e Microsoft Teams, il riepilogo email e l'email non ancora inviata, il numero per le chiamate in arrivo e i promemoria dei turni —, quindi chi rientra riparte dalle impostazioni predefinite. Ciò che lo nomina ancora, come l'utente chiamato da una regola delle chiamate in arrivo o un proprietario mantenuto su un incidente risolto, non lo notifica più: nulla viene inviato per conto di un progetto a chi non ne è membro, e un invito in sospeso non è ancora un'appartenenza. Questi punti mostrano **Non è più membro** accanto al nome, così potete mettere qualcun altro. Chi è stato invitato e non ha ancora accettato mostra invece **Invito non ancora accettato**. Se una sostituzione inoltra le chiamate di qualcuno a una persona che ha lasciato il progetto, viene chiamata invece la persona che la sostituzione copre. Lasciare il progetto scollega anche i client MCP che la persona aveva collegato al progetto, e il suo link personale al calendario di reperibilità mostra da quel momento un calendario vuoto. Su OneUptime Cloud, chi ritorna tramite il single sign-on del progetto lo conferma di nuovo dalla propria casella di posta.
- Se il progetto impone l'SSO e un utente non si è ancora autenticato tramite l'identity provider, viene trattato come utente SSO non autorizzato e non vede nulla finché non lo fa. Vedi [SSO](/docs/identity/sso).
- Con SCIM configurato, l'identity provider può creare, aggiornare e rimuovere automaticamente utenti e loro appartenenze ai team. Vedi [SCIM](/docs/identity/scim).

## Team

I team sono il modo in cui le autorizzazioni arrivano alle persone. Ogni nuovo progetto parte con tre team:

| Team | Autorizzazione che detiene | Modificabile |
| --- | --- | --- |
| Owners | `ProjectOwner` | No. Ha sempre almeno un membro. |
| Admin | `ProjectAdmin` | No |
| Members | `ProjectMember` | Sì — è un punto di partenza, modificatelo liberamente |

I team **Owners** e **Admin** sono bloccati di proposito: le loro autorizzazioni non si possono modificare e i team non si possono eliminare né rinominare. È questo che impedisce a un progetto di chiudersi fuori da solo per errore. Il team Owners deve sempre mantenere almeno un membro.

`ProjectOwner` è il livello di accesso più alto: fatturazione, eliminazione del progetto e tutto ciò che può fare un amministratore. `ProjectAdmin` copre tutto tranne la fatturazione e l'eliminazione del progetto.

Attivare o disattivare SMS, chiamate telefoniche, WhatsApp o Telegram per il progetto rientra nella fatturazione, perché ogni messaggio costa denaro. Solo `ProjectOwner`, il ruolo `BillingAdmin` (**Amministratore della fatturazione**) e l'autorizzazione `ManageProjectBilling` (**Manage Billing**) possono cambiare questi interruttori, in **Impostazioni del progetto > Notifiche > Canali di notifica** — non `ProjectAdmin`.

Aggiungere importi ai saldi prepagati del progetto rientra anch'esso nella fatturazione. Su OneUptime Cloud SMS, chiamate telefoniche, WhatsApp e Telegram sono pagati dal saldo in **Impostazioni del progetto > Notifiche > Canali di notifica**, e l'IA dai crediti IA in **Impostazioni del progetto > IA > Crediti IA**. Solo un Proprietario del progetto o qualcuno con **Manage Billing** può aggiungervi importi o cambiarne la **Ricarica automatica** — non un Amministratore del progetto. Un messaggio su un saldo in esaurimento dice chi può aggiungervi un importo, e solo queste persone hanno un pulsante **Aggiungi al saldo** funzionante o un link alla pagina.

Create tutti i team aggiuntivi che volete — «Reperibilità Frontend», «Supporto», «Revisori in sola lettura» — e date a ciascuno le autorizzazioni di cui ha bisogno. Su OneUptime Cloud, creare un team e cambiarne le autorizzazioni richiede il piano Scale.

**Creare un team** chiede un nome e il suo **Accesso**, cioè cosa possono fare i membri del team:

| Accesso | Cosa possono fare i membri del team |
| --- | --- |
| Amministratore del progetto | Creare, modificare ed eliminare qualsiasi cosa nel progetto, impostazioni comprese. Non la fatturazione, né l'eliminazione del progetto. |
| Membro del progetto | Creare, modificare ed eliminare monitor, incidenti, pagine di stato e le altre risorse del progetto. |
| Visualizzatore | Leggere tutto nel progetto e non modificare nulla. |
| Scegli le autorizzazioni più tardi | Ancora niente. Selezionato all'inizio. |

:::steps
1. Aprite **Team** dal menu **Prodotti**, sotto **Impostazioni**, e fate clic su **Crea team**.
2. Inserite il **Nome** del team e scegliete il suo **Accesso**. Un nome già usato da un altro team del progetto viene rifiutato, comunque siano scritte maiuscole, minuscole e spazi, così ogni selettore di team distingue i team tra loro. La descrizione si trova sotto **Altri campi**.
3. Create il team. Un team con un ruolo si apre sulla sua pagina **Membri**, pronto per invitare persone; con **Scegli le autorizzazioni più tardi** si apre sulla sua pagina **Autorizzazioni**, dove aggiungete un ruolo più ristretto come `IncidentMember`, o singole autorizzazioni.
:::

Il ruolo che scegliete diventa la prima autorizzazione del team, per tutte le risorse del progetto, appena il team esiste — esattamente come se lo aveste aggiunto con **Aggiungi ruolo** nella pagina Autorizzazioni del team. Vi vengono proposti solo i ruoli che detenete voi stessi, perché chiunque invitiate nel team riceve le sue autorizzazioni, e a chi può creare team ma non cambiare ciò che possono fare non viene chiesto. Se il ruolo non può essere aggiunto, il team viene creato comunque e un avviso sopra l'elenco vi rimanda a esso.

Dove trovarlo: aprite un team da **Team** per raggiungere **Membri** e **Autorizzazioni**; i suoi ruoli personalizzati e **Blocca autorizzazioni** si trovano sotto **Altre impostazioni** in fondo alla pagina Autorizzazioni, la cui intestazione chiusa mostra quanti ne ha il team per ciascuno. L'elenco **Team** contrassegna con **Stesso nome di un altro team** un team che ha lo stesso nome di un altro team, da prima che i nomi dovessero essere diversi, e indica quanti sono: confrontate i loro membri, poi rinominatene uno con **Rinomina** nella sua riga.

La pagina di un team ha una scheda **Usato da**: le policy di reperibilità le cui regole di escalation chiamano il team, e tutto ciò che il team possiede, dai monitor e dalle pagine di stato agli SLO, alle dashboard, all'infrastruttura e agli incidenti. Eliminare un team, dalla sua pagina o dall'elenco, lo dice prima: le sue policy smettono di chiamare i suoi membri e non ne è più proprietario. Ciò che non puoi aprire viene contato, non nominato.

## Autorizzazioni

Un'autorizzazione è una singola capacità. Ci sono due modi di assegnarle, ed entrambi si trovano nella scheda **Autorizzazioni** del team.

### Ruoli

Un ruolo raggruppa un'intera area del prodotto a uno di tre livelli:

- **Admin** — ciò che fa il Member, più la configurazione propria dell'area, come le gravità e gli stati di incidenti e avvisi, gli stati dei monitor e gli stati di manutenzione.
- **Member** — il lavoro quotidiano: creare, modificare ed eliminare le risorse dell'area, con le loro note, proprietari e modelli. Per le pagine di stato e la reperibilità, il Member fa tutto ciò che fa l'Admin.
- **Viewer** — sola lettura.

`MonitorAdmin`, `IncidentMember`, `StatusPageViewer` e così via. I ruoli sono ciò che vi serve quasi sempre: restano corretti man mano che OneUptime aggiunge funzionalità, perché una nuova tabella legata ai monitor viene aggiunta ai ruoli monitor esistenti invece di richiedere una nuova concessione da parte vostra.

**Aggiungi ruolo** chiede prima fin dove arriva il ruolo. **Tutto il progetto** elenca i quattro ruoli che coprono l'intero progetto — Proprietario del progetto, Amministratore del progetto, Membro del progetto e Visualizzatore — ciascuno con una riga su a cosa serve. **Un'area** elenca le aree, ciascuna con l'icona del suo prodotto: sceglietene una, poi il suo livello. **Cerca ruoli** trova qualsiasi ruolo per nome, area o per quello che fa.

Flussi di lavoro e runbook sono l'eccezione. Entrambi eseguono codice nel vostro progetto — un flusso di lavoro i suoi passi, un runbook i suoi script sui vostri Runner —, quindi `WorkflowMember` apre i flussi di lavoro e le loro esecuzioni e li esegue a mano, e `RunbookMember` apre i runbook e le loro esecuzioni e li esegue: avvia un'esecuzione, completa o salta i suoi passi e la annulla. Nessuno dei due crea, modifica o elimina ciò che esegue; `WorkflowAdmin` e `RunbookAdmin` li costruiscono. Un ruolo esegue solo i runbook che il suo ambito raggiunge, quindi un `RunbookMember` limitato ad alcune etichette esegue i runbook che le portano. Vedi [Autorizzazioni dei flussi di lavoro](/docs/workflows/configuration#autorizzazioni) e [Autorizzazioni dei runbook](/docs/runbooks/configuration#autorizzazioni).

Le regole di un'area (regole di etichette, di proprietari, di reperibilità, di raggruppamento e di promemoria), i campi personalizzati, gli SLA e i segreti sono configurazione del progetto: richiedono `ProjectAdmin`, qualunque ruolo d'area abbia la persona. Lo stesso vale per chiavi API, team e loro autorizzazioni, etichette, SSO e domini — i ruoli Settings si occupano di servizi, sonde, infrastruttura e integrazioni del progetto, non di chi può fare cosa.

La fatturazione ha tre ruoli propri. `BillingViewer` legge la fatturazione del progetto — il piano e l'abbonamento, le fatture, l'utilizzo, i saldi, i crediti IA, i metodi di pagamento e i recapiti di fatturazione — e non modifica nulla. `BillingMember` scarica anche le fatture e modifica i recapiti di fatturazione. `BillingAdmin` fa ciò che fa `BillingMember` e attiva e disattiva SMS, chiamate telefoniche, WhatsApp e Telegram. Cambiare il piano, i metodi di pagamento o i saldi, e pagare le fatture, richiede `ProjectOwner` o **Manage Billing**; nelle pagine di fatturazione quei pulsanti sono bloccati per tutti gli altri e indicano chi può usarli.

Tutti i {{PERMISSION_ROLE_COUNT}} ruoli sono elencati nel [Riferimento delle autorizzazioni](/docs/permissions/reference).

### Livelli di prodotto

Un livello di prodotto dà a un team un solo prodotto, a un solo livello, e nient'altro del progetto: `CloudAdmin`, `NetworkViewer`, `HostMember`. Ogni livello fa sui record propri del prodotto ciò che un ruolo dell'intero progetto fa su ogni record:

- **Visualizzatore** legge lì ciò che legge il ruolo Visualizzatore, e non modifica nulla.
- **Membro** crea, modifica ed elimina anche i record del prodotto, come fa un Membro del progetto.
- **Amministratore** fa lì anche ciò che fa un Amministratore del progetto: le impostazioni del prodotto, le sue connessioni e credenziali, e le sue regole di etichette e di proprietari.

Un livello non raggiunge mai un altro prodotto, né le impostazioni, i team, i membri, le chiavi API, l'SSO o la fatturazione del progetto.

:::steps
1. Aprite la pagina **Autorizzazioni** del team.
2. In **Accesso ai prodotti**, scegliete un livello per ogni prodotto con cui lavora il team. Svuotate il livello di un prodotto per togliere quel prodotto al team.
:::

- **I Monitor, gli Incidenti e le altre aree con ruoli propri** si assegnano con **Aggiungi ruolo**, sotto **Un'area**. Lo stesso vale per i ruoli Telemetry, per Log, Metriche, Tracce, Profili ed Eccezioni, e per i ruoli Security.
- **IA / LLM, Inventario e Moduli** hanno solo un livello Visualizzatore e un livello Amministratore, perché un Membro del progetto non vi modifica nulla.
- **Un livello è un'autorizzazione come le altre.** Potete limitarlo ad alcune etichette o ai record posseduti nella tabella delle autorizzazioni, bloccarlo, inserirlo in un ruolo personalizzato o assegnarlo a una chiave API. Come per ogni autorizzazione, potete assegnare un livello solo se lo detenete voi stessi, a meno che non siate Proprietari del progetto. Se un blocco vi toglie una parte di un livello, non potete assegnare neanche quel livello; un Proprietario del progetto può ancora farlo, ma non a una chiave API. Un flusso di lavoro agisce come Amministratore del progetto, a meno che il suo [Esegui come](/docs/workflows/configuration#esegui-come) non indichi altro, quindi lo stesso vale per tutto ciò che permette di costruire flussi di lavoro nell'intero progetto, come Membro del progetto o `WorkflowAdmin`, se un blocco vi toglie una parte di Amministratore del progetto.
- **Un livello legge i record del prodotto, non la sua telemetria.** Un team con `HostViewer` vede gli host del progetto, e per i loro grafici gli serve anche `TelemetryViewer`.
- **Gli stati dei monitor e le sonde sono di tutto il progetto.** Ogni membro legge come si chiama uno stato, come legge le etichette. Chi può configurare qualcosa per cui lavora una sonda, come un dispositivo di rete, un vCenter o un database, sceglie per questo una delle sonde del progetto.

### Autorizzazioni granulari

Ogni singola capacità si può assegnare anche da sola — `CreateProjectMonitor`, `ReadProjectIncident`, `DeleteProjectStatusPage` e altre {{PERMISSION_TOTAL_COUNT}}. Usatele quando un ruolo è troppo ampio e dovete concedere esattamente una cosa.

Un'autorizzazione a modificare o eliminare qualcosa raggiunge solo ciò che potete anche leggere, quindi concedete con essa l'autorizzazione di lettura corrispondente: `EditProjectIncident` non modifica alcun incidente senza `ReadProjectIncident`. Un record letto attraverso un altro, come la nota di un incidente, richiede anche un'autorizzazione a leggere quell'altro record: `ReadIncidentInternalNote` non raggiunge alcuna nota senza un'autorizzazione a leggere gli incidenti, e `CreateIncidentInternalNote` aggiunge una nota solo a un incidente che potete leggere. I ruoli comprendono già entrambe.

Sono anche le chiavi da usare quando create chiavi API, e quelle che si aspettano l'API e il provider Terraform.

L'elenco completo è nel [Riferimento delle autorizzazioni](/docs/permissions/reference).

### Ruoli personalizzati

Un ruolo personalizzato è un insieme di autorizzazioni a cui date un nome una volta e che assegnate a team e chiavi API: per esempio un «Gestore degli incidenti» fatto di `IncidentMember`, `AlertMember` e `OnCallViewer`, oppure un «Responsabile del team». Ogni team e ogni chiave a cui lo assegnate riceve le stesse autorizzazioni, e le modificate per tutti in un unico punto. Su OneUptime Cloud, i ruoli personalizzati richiedono il piano Scale, come la modifica delle autorizzazioni di un team. In self-hosting fanno parte della Enterprise Edition: nella Community Edition i ruoli che i vostri team e le vostre chiavi API hanno già continuano ad applicarsi, e si possono togliere a un team o a una chiave o eliminare, ma non creare né modificare.

:::steps
1. Aprite **Team** dal menu **Prodotti**, sotto **Impostazioni**. Espandete **Impostazioni** nel menu laterale, scegliete **Ruoli** e fate clic su **Crea: Ruolo personalizzato**.
2. Scrivete il suo **Nome** e scegliete sotto **Autorizzazioni** i ruoli integrati che raggruppa, per ogni risorsa del progetto. La descrizione è sotto **Altri campi**.
3. Create il ruolo. Si apre sulla sua pagina, dove **Aggiungi ruolo** aggiunge un altro ruolo integrato e **Aggiungi autorizzazione** (nel menu **⋯** della scheda) una singola autorizzazione, ciascuna con un ambito ed etichette, come su un team.
4. Fate clic su **Assegna a un team** sotto **Team con questo ruolo**, oppure su **Assegna a una chiave API** sotto **Chiavi API con questo ruolo**. Anche la pagina **Autorizzazioni** di un team e la pagina di una chiave API hanno **Aggiungi ruolo personalizzato**, sotto **Altre impostazioni**, e **Crea team** e **Crea: Chiave API** offrono sotto **Accesso** i ruoli personalizzati che potreste assegnare.
:::

- I membri di un team ricevono ogni autorizzazione dei suoi ruoli personalizzati, con lo stesso ambito e le stesse etichette, esattamente come se il team le avesse direttamente. Un blocco sul team vince comunque.
- Un ruolo resta collegato ai team e alle chiavi API che lo hanno: una sua modifica li raggiunge tutti subito, e la pagina del ruolo dice quanti team, persone e chiavi sono. Raggiunge anche i flussi di lavoro eseguiti con il ruolo, che la pagina del ruolo elenca in **Flussi di lavoro eseguiti come questo ruolo**. **Rimuovi** toglie il ruolo a un team o a una chiave. Eliminare il ruolo stesso toglie le sue autorizzazioni a ogni team e chiave che lo ha; mantengono tutto il resto che hanno. I flussi di lavoro eseguiti con il ruolo si fermerebbero, quindi la sua eliminazione li elenca e chiede come vengono eseguiti d'ora in poi: con le autorizzazioni predefinite o con un altro ruolo che potresti dare a un team. Chi non può modificare i flussi di lavoro non può eliminarlo finché non vengono cambiati.
- Potete mettere in un ruolo, e assegnare come ruolo a un team o a una chiave API, solo ciò che potreste dargli direttamente: un ruolo con un'autorizzazione che non avete con un ambito uguale o più ampio, o di cui un blocco vi toglie una parte, viene rifiutato, e il rifiuto nomina l'autorizzazione e il blocco. Un ruolo non contiene mai `ProjectOwner`, e **Owners** e **Admin** non ne ricevono mai uno.
- La pagina **Autorizzazioni** di un team e la pagina di una chiave API elencano i loro ruoli personalizzati sotto **Altre impostazioni**, dopo le loro autorizzazioni; la sua intestazione chiusa dice quanti ne hanno. Ciò che un ruolo dà si modifica sulla pagina del ruolo, non su quella del team o della chiave.
- Una chiave API riceve ogni autorizzazione dei suoi ruoli personalizzati, con le stesse etichette, come se la chiave le avesse direttamente, e un blocco sulla chiave vince comunque. Un'autorizzazione che il ruolo limita a ciò che qualcuno possiede non dà nulla a una chiave: una chiave non possiede nulla.
- I ruoli integrati sono elencati sotto **Ruoli integrati**, in fondo alla pagina **Ruoli**.

### Concedere e bloccare

Ogni team ha due elenchi:

- **Autorizzazioni** (concedere) — ciò che questo team può fare.
- **Blocca autorizzazioni** — ciò che questo team non può mai fare, a prescindere da qualsiasi voce concessa.

Entrambi si trovano nella pagina **Autorizzazioni** del team. Pochi team hanno bisogno di un blocco, perciò le autorizzazioni bloccate sono chiuse sotto **Altre impostazioni** in fondo alla pagina.

> [!WARNING]
> **Il blocco vince sempre.** Una voce di blocco senza etichette toglie del tutto quella capacità al team. Una voce di blocco con etichette la toglie solo per le risorse che portano quelle etichette — utile per «questo team può modificare i monitor, tranne quelli etichettati Production». Un'esecuzione di un runbook non ha etichette, quindi per avviare le esecuzioni e farle avanzare contano le etichette del runbook.

Un'autorizzazione non può portare etichette di restrizione in entrambi gli elenchi contemporaneamente; OneUptime rifiuta la seconda con una spiegazione.

Le voci concesse a un utente si sommano su tutti i suoi team, ma un blocco si applica a tutto ciò che l'utente fa: un blocco senza etichette su un team toglie la capacità anche dove un altro team la concede, e una voce di blocco non concede mai nulla. Se qualcuno ha meno accesso del previsto, cercate un blocco in ciascuno dei suoi team; se ne ha di più, cercate una concessione in ciascun team.

### Cambiare uno stato

Un incidente, un avviso, un episodio di avvisi o di incidenti e un evento di manutenzione cambiano stato, e un monitor cambia il suo stato, con una nuova riga nella loro cronologia degli stati. **Riconosci**, **Risolvi**, **Cambia stato**, la pagina **Cronologia stato**, l'API e i flussi di lavoro ne aggiungono tutti una. Aggiungerla richiede l'autorizzazione di creazione di quella cronologia, insieme a un'autorizzazione a leggere il record che modifica:

| Per cambiare lo stato di | Serve |
| --- | --- |
| Un incidente | **Create Incident State Timeline** |
| Un avviso | **Create Alert State Timeline** |
| Un episodio di avvisi | **Create Alert Episode State Timeline** |
| Un episodio di incidenti | **Create Incident Episode State Timeline** |
| Un evento di manutenzione | **Create Scheduled Maintenance State Timeline** |
| Un monitor (il suo stato) | **Create Monitor Status Timeline** |

Il record prende poi il nuovo stato da OneUptime stessa, con ciò che lo accompagna, come il momento in cui un episodio è stato risolto o quello in cui un evento di manutenzione ricorderà di nuovo ai suoi iscritti. Un cambio quindi non richiede anche un'autorizzazione a modificare il record: un ruolo personalizzato con **Create Incident State Timeline** ma senza **Edit Incident** cambia lo stato di un incidente. Per impedire a un team di cambiare stati, bloccate l'autorizzazione di creazione della cronologia; un blocco su **Edit Incident** lascia stare i cambi di stato. Le etichette, i proprietari e i record privati restringono l'autorizzazione di creazione della cronologia come restringono qualsiasi altra, attraverso il record di cui cambia lo stato: vedete le regole sull'ambito più sotto.

Solo lo stato viene scritto per voi. Una nota pubblicata con un cambio viene pubblicata a vostro nome e richiede l'autorizzazione propria della nota, come descritto in [Avvisare gli iscritti alla pagina di stato di un cambio di stato](/docs/incidents/states-and-severities#informare-gli-iscritti-alla-pagina-di-stato-di-un-cambio-di-stato). Riconoscere gli avvisi di un incidente mentre lo dichiarate richiede lo stesso che riconoscere ciascuno di essi nella sua pagina: **Create Alert State Timeline**, ristretta attraverso ogni avviso, e nessun **Edit Alert**. Vedi [Riconoscere gli avvisi mentre dichiarate](/docs/incidents/linked-alerts#riconoscere-gli-avvisi-mentre-dichiarate).

## Ambito: fin dove arriva un'autorizzazione concessa

Ogni autorizzazione concessa ha un ambito: quando la aggiungete, **Ambito** si trova sotto **Altri campi** e parte dalla prima di queste risposte:

| Ambito | Significato |
| --- | --- |
| Tutte le risorse nel progetto | Il valore predefinito, e ciò che serve alla maggior parte dei team. L'autorizzazione si applica a ogni risorsa corrispondente. |
| Solo le risorse di loro proprietà | L'autorizzazione si applica solo alle risorse di proprietà della persona che agisce o del team a cui è assegnata, non alle risorse di proprietà soltanto di un altro dei suoi team. |
| Solo le risorse con determinate etichette | L'autorizzazione si applica solo alle risorse che portano almeno una delle etichette scelte. |

A un ruolo vengono offerte tutte e tre le risposte. A una singola autorizzazione, aggiunta con **Aggiungi autorizzazione**, viene offerto un ambito ovunque uno la restringa, con le sole risposte che la restringono: **Create Workflow** può essere limitata ai flussi di lavoro di proprietà di un team, o ad alcune etichette, proprio come **Edit Workflow**, mentre un'autorizzazione su qualcosa che tutti condividono, come **Create Label**, non offre alcun ambito, perché nessuno la restringerebbe. La singola autorizzazione di una chiave API prende etichette ovunque le etichette la restringano. Un blocco non è mai limitato alle risorse possedute: toglie un'autorizzazione ovunque o, con le etichette, alle risorse che le portano.

**Possedute** è il modo più semplice di costruire un modello «ognuno si occupa dei propri servizi»: date a un team `MonitorAdmin` con ambito Possedute, poi rendete quel team proprietario dei monitor di cui è responsabile. Restringe ogni risorsa che può avere proprietari — monitor, incidenti, dashboard, servizi, gruppi di monitor, pianificazioni di reperibilità e simili — e ciò che le appartiene, come i livelli di una pianificazione. Sonde, Runner, agenti IA, pianificazioni di reperibilità, siti di rete e modelli di incidenti e di manutenzione sono ciò con cui si configurano altre risorse, quindi un'autorizzazione con ambito Possedute continua a leggerli tutti e potete sceglierne uno qualsiasi; modifica ed elimina solo quelli di cui voi o i vostri team siete proprietari. La chiave di un Runner, che permette a chiunque la possieda di agire come quel Runner, si vede solo sui Runner di cui voi o i vostri team siete proprietari. La configurazione del progetto (stati degli incidenti, etichette) non ha proprietari, quindi lì un ruolo con ambito Possedute si comporta normalmente. Anche le pagine proprie di Data Observability rispettano il vostro ambito: la **Panoramica**, **Problemi** e il numero accanto a **Panoramica** contano ed elencano solo le tabelle, i controlli e le pipeline che potete leggere, e un'azione su una tabella o un controllo, come **Esegui ora**, raggiunge solo quelli che potete leggere o modificare.

L'autorizzazione con ambito Possedute di un team raggiunge ciò che appartiene a quel team, non ciò che appartiene agli altri team della persona. Chi fa parte di due team, uno con `IncidentMember` con ambito Possedute e l'altro con `Viewer` con ambito Possedute, modifica gli incidenti di proprietà del primo team e i propri, e si limita a vedere quelli di proprietà del secondo. Un'autorizzazione con ambito Possedute aggiunge anche proprietari solo alle risorse di proprietà della persona o del team a cui è assegnata, quindi non si può rendere il primo team proprietario degli incidenti del secondo per aggirare la regola. L'autorizzazione con ambito Possedute di un ruolo personalizzato raggiunge ciò che appartiene a ciascun team a cui il ruolo è assegnato.

**Etichette** è la versione più manuale della stessa idea: etichettate le risorse, poi concedete autorizzazioni limitate a quelle etichette.

Un dettaglio che legge solo chi può modificare una risorsa, come le chiavi segrete di un monitor, la chiave di un Runner, l'URL webhook di un flusso di lavoro o le credenziali SNMP di un dispositivo di rete, segue anch'esso le etichette. Con `Viewer` su tutto il progetto e `ProjectMember` limitato all'etichetta Production, aprite ogni monitor e vedete le chiavi segrete solo dei monitor con l'etichetta Production. Un filtro su un dettaglio del genere raggiunge solo le risorse in cui potete vederlo, e un ordinamento in base a esso viene rifiutato: un elenco non propone di ordinare in base a esso, e la (i) accanto al suo nome spiega perché. In un modulo di modifica, un dettaglio del genere che non potete vedere su questa risorsa è inizialmente vuoto, e lasciarlo vuoto mantiene il valore salvato. Lo stesso vale quando OneUptime elenca risorse di tutti i vostri progetti, ciascun progetto secondo le vostre autorizzazioni in quel progetto, e quando un dettaglio viene letto attraverso un'altra risorsa, come il resoconto che una sonda tiene del proprio ricevitore di trap SNMP e che la **Panoramica** di un dispositivo di rete mostra: lo vedete solo dove arriva la vostra autorizzazione a leggerlo.

**Un dettaglio di una risorsa mostrato su un'altra segue le autorizzazioni della prima.** La sensibilità, l'esposizione e il punteggio di rischio di un archivio dati, che le sue tabelle, i suoi problemi, risultati, accessi e scansioni mostrano, vengono letti solo dove potete leggerli sull'archivio stesso: con un'autorizzazione limitata ad alcune etichette, sugli archivi che ne portano una; con l'ambito Possedute, sugli archivi di cui voi o i vostri team siete proprietari; e mai su un archivio che porta un'etichetta che un blocco toglie. Lo stesso vale per ogni dettaglio di questo tipo, come i conteggi di una scansione sui risultati che ha controllato, l'ID di un account cloud sui suoi archivi dati e lo stato di un'esecuzione di playbook sui blocchi che ha creato, che leggete solo quando potete leggere il caso di sicurezza per cui è stata eseguita. Altrove il dettaglio resta vuoto, e non viene mai mostrato come qualcosa che non è. Filtrare un elenco per un dettaglio del genere, come le tabelle per il punteggio di rischio del loro archivio, trova solo le risorse dove potete leggerlo, e ordinare per esso viene rifiutato finché l'elenco ne contiene una dove non potete.

**Il Dashboard blocca ciò che la vostra autorizzazione non raggiunge, e dice perché.** Su una risorsa fuori dalla sua portata, **Modifica** ed **Elimina** sono bloccati e indicano a quali etichette è limitata la vostra autorizzazione, che è limitata alle risorse di cui voi o i vostri team siete proprietari, o entrambe le cose. Lo stesso vale per ciò che appartiene alla risorsa, come i suoi proprietari: su un monitor fuori dalle vostre etichette, o su uno di cui né voi né i vostri team siete proprietari quando la vostra autorizzazione ha l'ambito Possedute, **Aggiungi proprietario** è bloccato e i proprietari non si possono rimuovere. Ciò che appartiene a un monitor ma nomina anche un'altra risorsa con etichette proprie, come le sonde che lo controllano, o i monitor di una pagina di stato, viene bloccato in base alle etichette di entrambi: un'autorizzazione limitata a etichette lo raggiunge attraverso l'uno o l'altro, e un blocco con etichette lo toglie attraverso l'uno o l'altro. Così **Elimina** su una sonda è bloccato quando né il monitor né la sonda portano un'etichetta a cui è limitata la vostra autorizzazione, e lo dice, e quando uno dei due porta un'etichetta che un blocco toglie, e dice quale. L'aggiunta di una sonda si decide quando salvate, perché la sonda si sceglie nel modulo, e così pure una riga che nomina una risorsa che non potete leggere. Per sapere se siete proprietari di una risorsa, la sua pagina chiede una volta a OneUptime chi ne è proprietario, e offre i pulsanti che dipendono dalla risposta solo quando questa arriva; un elenco lo chiede una volta per le righe sullo schermo. Gli elenchi bloccano ogni riga allo stesso modo, ed eliminare più righe insieme lascia fuori quelle che non potete eliminare, spiegando perché.

**Agire sull'intero progetto richiede un'autorizzazione che lo raggiunga.** **Esegui ora** di una regola applica la regola a ogni risorsa del progetto, e le regole di assegnazione del sito, di etichetta dei dispositivi e di importazione automatica di una rete a ogni dispositivo di rete o scansione, quindi richiede autorizzazioni con ambito su tutte le risorse del progetto: un'autorizzazione limitata a etichette o alle risorse possedute non basta, e un blocco con etichette sulle risorse che un'esecuzione modifica rifiuta l'esecuzione, perché modificherebbe anche le risorse che portano quelle etichette. Una sostituzione utente globale si applica a ogni policy di reperibilità, quindi aggiungerla o eliminarla richiede allo stesso modo l'autorizzazione per le sostituzioni con ambito su tutte le risorse del progetto; un team con ambito su ciò che possiede, o su alcune etichette, aggiunge sostituzioni su quelle pianificazioni e policy. Vedi [Chi può aggiungere sostituzioni](/docs/on-call/user-overrides#chi-può-aggiungere-sostituzioni). Un calendario delle festività è condiviso da tutto il progetto, quindi crearne, modificarne o eliminarne uno, o una sua festività, richiede anch'esso l'autorizzazione per le pianificazioni di reperibilità con ambito su tutte le risorse del progetto; un team con un ambito più ristretto sceglie comunque un calendario per i livelli delle proprie pianificazioni. Vedi [Festività](/docs/on-call/schedules#festività).

Alcuni ruoli sono per definizione validi su tutto il progetto e non offrono alcun ambito, perché restringerli non avrebbe senso — «Amministratore della fatturazione, ma solo per la fatturazione che possiedo» non descrive nulla:

{{PERMISSION_SCOPE_EXEMPT_ROLES}}

## Proprietari

Un proprietario è un utente o un team associato a una risorsa specifica. La maggior parte delle risorse che rappresentano qualcosa che gestite — monitor, incidenti, avvisi, eventi di manutenzione, policy di reperibilità, dashboard, servizi, pagine di stato, flussi di lavoro, runbook e SLO — ha una scheda **Proprietari**.

I proprietari svolgono due compiti:

1. **Notifica.** I proprietari sono coloro che OneUptime avvisa quando succede qualcosa alla risorsa — un monitor va giù, viene creato un incidente, uno SLO inizia a consumare il suo budget di errore.
2. **Accesso, quando lo chiedete.** La proprietà è ciò su cui si risolve l'ambito di autorizzazione `Owned` (Possedute). Un utente corrisponde se è personalmente proprietario, o se lo è uno dei team a cui appartiene.

La proprietà da sola non concede nulla. Essere proprietari di un monitor non vi permette di modificarlo a meno che un vostro team non detenga anche un'autorizzazione sui monitor. La proprietà restringe l'accesso; non lo amplia mai.

Chi possiede una risorsa si legge attraverso la risorsa. I proprietari di un monitor o di qualsiasi altra risorsa vengono elencati, letti, aggiunti e rimossi solo da chi può leggere quella risorsa, e un'autorizzazione sui soli proprietari non raggiunge i proprietari di nessuna risorsa che non potete leggere. Anche l'aggiunta e la rimozione dei proprietari seguono l'ambito dell'autorizzazione che le consente: con l'ambito `Owned` raggiunge solo le risorse di cui voi o uno dei vostri team siete già proprietari, per quante altre ne possiate leggere, quindi poter leggere un monitor non vi permette di farvene proprietari. Un proprietario si aggiunge o si rimuove, ma non si sposta mai su un'altra risorsa.

### Proprietari dei team

Anche un team ha proprietari: le persone e i team che se ne occupano. Sono mostrati nella pagina del team e nell'elenco dei team, e si aggiungono e si rimuovono con **Edit Team**. I team **Owners** e **Admin**, che fanno parte di ogni progetto, non ne hanno. Per aggiungere o rimuovere i proprietari di più team insieme, selezionali nell'elenco dei team e scegli **Aggiungi proprietario** o **Rimuovi proprietario** in **Azioni di massa**; **Owners** e **Admin** vengono saltati.

Sei autorizzazioni dei team possono essere limitate all'ambito Possedute: **Create Team**, **Edit Team**, **Delete Team**, **Invite New Members**, **Remove Team Members** e **Edit Team Permissions**. Con ambito Possedute, ognuna raggiunge solo i team di proprietà vostra o del team a cui è assegnata, con i loro membri, autorizzazioni, ruoli personalizzati e impostazioni di conformità. Chi crea un team con **Create Team** con ambito Possedute ne diventa il primo proprietario. La lettura dei team non viene mai ristretta: un team viene scelto ovunque come proprietario, come reperibile e come destinatario, quindi chiunque possa leggere i team vede ogni team, chi ne fa parte e cosa può fare.

Ci sono due modi per lasciare che le persone si occupino dei propri team. Rendete un team proprietario di se stesso e assegnategli **Invite New Members** e **Remove Team Members** con ambito Possedute: i suoi membri vi invitano allora persone e le rimuovono. Oppure aggiungete persone come proprietari dei loro team e assegnate al team **Members** le stesse due autorizzazioni con ambito Possedute: ogni persona si occupa allora dei team di sua proprietà. Invitare qualcuno gli trasmette le autorizzazioni del team, e potete trasmettere solo autorizzazioni che detenete: un membro di un team ne detiene le autorizzazioni tramite il team, quindi può invitarvi persone, a meno che un blocco non gli tolga una parte di quelle autorizzazioni.

**Edit Team Permissions** con ambito Possedute assegna autorizzazioni e ruoli personalizzati solo ai team che raggiunge, e solo lì li toglie; come ovunque, potete assegnare solo ciò che detenete voi stessi e che nessun blocco vi toglie. Non modifica mai un ruolo personalizzato in sé: un ruolo personalizzato può essere assegnato a qualsiasi team, quindi modificarlo richiede **Edit Team Permissions** per l'intero progetto.

## Etichette

Le etichette sono contrassegni validi in tutto il progetto che applicate alle risorse. Servono a due scopi: filtrare e raggruppare nella dashboard, e restringere le autorizzazioni come descritto sopra.

Una restrizione per etichette è soddisfatta se la risorsa porta **almeno una** delle etichette dell'autorizzazione. Una risorsa senza alcuna etichetta non soddisfa nessuna autorizzazione limitata per etichette.

Un record senza etichette proprie, come la nota di un incidente, un annuncio di una pagina di stato o un insight IA su un servizio o un host, porta le etichette dei record a cui appartiene o di cui tratta. Un'autorizzazione limitata a etichette lo raggiunge quando uno di quei record porta una delle etichette dell'autorizzazione, e un blocco con etichette lo esclude quando uno di essi porta un'etichetta bloccata, per la lettura, la modifica e l'eliminazione allo stesso modo. Un record che non riguarda nessuno di essi, come un insight IA sul progetto nel suo insieme, appartiene al progetto: una restrizione per etichette non lo restringe, e un blocco con etichette non lo esclude. Le etichette di una pagina di stato eliminata restano legate ai suoi annunci: un blocco con una di quelle etichette continua a escluderli, anche dopo che sono stati messi su altre pagine. Un insight IA che non dice che cosa riguarda lo legge solo chi può leggere tutti gli insight.

Dove trovarlo: **Impostazioni del progetto > Base > Etichette**. Il colore di una nuova etichetta è già scelto quando si apre il suo modulo, uno che le etichette elencate nella pagina non usano ancora; sceglietene un altro se volete. Su OneUptime Cloud, creare e modificare etichette richiede il piano Growth.

## Telemetria

Log, trace, metriche, eccezioni, profili e riproduzioni di sessione appartengono alla risorsa che li ha inviati: un servizio, un host, un cluster Kubernetes, un monitor, un'applicazione RUM e simili. Un'autorizzazione di telemetria legge fin dove arriva il suo ambito:

- **Tutte le risorse** legge la telemetria di ogni risorsa del progetto.
- **Possedute** legge la telemetria delle risorse che voi o uno dei vostri team possedete, e la telemetria che non nomina alcuna risorsa.
- **Etichette** legge la telemetria delle risorse che portano una delle etichette dell'autorizzazione.

Un blocco con etichette su un'autorizzazione di telemetria esclude la telemetria delle risorse che portano quelle etichette, qualunque altra cosa deteniate. Questo vale ovunque si legga la telemetria: negli explorer e nei loro grafici, filtri ed elenchi di attributi, nelle esportazioni, nelle riproduzioni di sessione e in ciò che l'assistente IA legge per voi. Vale anche dopo l'eliminazione di una risorsa, finché la sua telemetria viene conservata. Possedute ed Etichette non leggono più la telemetria di una risorsa eliminata. L'elenco dei nomi delle metriche mostra le metriche che riporta un servizio che potete leggere, e le metriche che nessun servizio riporta, come quelle di host e cluster. Se potete leggere anche la telemetria di altri tipi di risorse, come host o cluster, mostra tutti i nomi delle metriche.

L'eliminazione della telemetria si attiene alle stesse risorse: un'eliminazione raggiunge le righe delle risorse che raggiungono sia la vostra autorizzazione a leggere il segnale sia quella a eliminarlo, meno quelle che un blocco con etichette su una delle due esclude, e avviene in un progetto alla volta.

I log dei monitor, la cronologia degli SLO, i flussi di rete e le allocazioni dei costi Kubernetes si leggono allo stesso modo, attraverso il monitor, lo SLO, il dispositivo di rete o il cluster a cui appartengono: Possedute ed Etichette raggiungono le righe dei record che potete leggere, e un blocco con etichette esclude le righe dei record che portano quelle etichette. Il log di audit e gli indicatori di threat intelligence li legge in tutto il progetto chi può leggerli.

## Chiavi API

Le chiavi API ricevono le autorizzazioni direttamente, sulla chiave stessa, o tramite i ruoli personalizzati che hanno — non appartengono a team e non sono influenzate dall'appartenenza ai team.

- Assegnate le stesse autorizzazioni granulari, gli stessi ruoli e ruoli personalizzati che dareste a un team.
- Le chiavi supportano le **autorizzazioni bloccate** e le **restrizioni per etichette**, come i team.
- Le chiavi **non** supportano l'ambito Possedute. La proprietà si risolve rispetto a un utente, e una chiave non è un utente, quindi concedete alle chiavi l'accesso di cui hanno bisogno in modo esplicito. L'autorizzazione di un ruolo personalizzato con l'ambito Possedute non dà nulla a una chiave.

**Creare una chiave** chiede un nome e il suo **Accesso**:

| Accesso | Cosa può fare la chiave |
| --- | --- |
| Amministratore del progetto | Creare, modificare ed eliminare qualsiasi cosa nel progetto, impostazioni comprese. Non la fatturazione, né l'eliminazione del progetto. |
| Membro del progetto | Creare, modificare ed eliminare monitor, incidenti, pagine di stato e le altre risorse del progetto, come può un membro del progetto. |
| Visualizzatore | Leggere tutto nel progetto e non modificare nulla. |
| Un ruolo personalizzato | Tutto ciò che il ruolo consente, tranne ciò che limita alle risorse che qualcuno possiede. Elencato quando il vostro progetto ne ha uno che potreste assegnare. |
| Scegli le autorizzazioni più tardi | Ancora niente. Selezionato all'inizio. |

:::steps
1. Aprite **Impostazioni del progetto > Avanzato > Chiavi API** e fate clic su **Crea: Chiave API**. Su OneUptime Cloud, le chiavi API richiedono il piano Growth.
2. Inserite il **Nome** della chiave e scegliete il suo **Accesso**. La descrizione e la data di scadenza si trovano sotto **Altri campi**; una chiave scade un anno dopo il giorno in cui viene creata, a meno che non scegliate un'altra data, e la sezione chiusa lo indica.
3. Create la chiave. OneUptime la mostra una sola volta, in una finestra di dialogo: copiatela lì. Poi si apre la sua pagina.
:::

Il ruolo che scegliete diventa la prima autorizzazione della chiave appena la chiave esiste, esattamente come se lo aveste aggiunto nella pagina della chiave. Vi vengono proposti solo i ruoli che detenete voi stessi — una chiave non può mai ricevere più di quanto abbia la persona che la concede — e a chi può creare chiavi ma non cambiare ciò che possono fare non viene chiesto.

Nella pagina di una chiave, **Ruoli personalizzati**, sotto **Altre impostazioni**, elenca i ruoli personalizzati della chiave non appena il vostro progetto ne ha uno, e **Aggiungi ruolo personalizzato** gliene dà un altro. **Aggiungi ruolo** aggiunge un ruolo dallo stesso elenco che offre la scheda Autorizzazioni di un team, e **Aggiungi autorizzazione** (nel menu **⋯** della scheda) aggiunge una singola autorizzazione granulare. **Blocca autorizzazioni** si trova sotto **Altre impostazioni** in fondo alla pagina, la cui intestazione chiusa mostra quante ne ha la chiave.

> [!TIP]
> Date a ogni integrazione la sua chiave, con l'insieme di autorizzazioni più ristretto che funzioni, così potete revocarne una senza disturbare le altre.

## Come OneUptime decide se una richiesta è consentita

Per un utente che ha effettuato l'accesso, in ordine:

```mermaid title="Come viene decisa una richiesta"
flowchart TB
    Request["Una richiesta"]
    Teams["I vostri team in questo progetto<br/>(solo inviti accettati)"]
    Block{"Un blocco senza etichette<br/>su questa operazione?"}
    Allow{"Un'autorizzazione<br/>che la consente?"}
    Scope["Restringere al suo ambito:<br/>Tutti, Possedute o Etichette"]
    LabelBlocks["Escludere i record che<br/>un blocco con etichette toglie"]
    Read["Limitare modifiche ed eliminazioni<br/>a ciò che potete leggere"]
    Refused["Rifiutata"]
    Allowed["Consentita, sui<br/>record rimasti"]
    Request --> Teams --> Block
    Block -->|"sì"| Refused
    Block -->|"no"| Allow
    Allow -->|"no"| Refused
    Allow -->|"sì"| Scope --> LabelBlocks --> Read --> Allowed
```

1. Trovare i team a cui l'utente appartiene in questo progetto, contando solo gli inviti accettati. Una richiesta raggiunge solo i record di questo progetto: un record di un altro progetto, indicato tramite il suo id o in un filtro, viene trattato come se non esistesse.
2. Raccogliere tutte le righe di autorizzazione di quei team — concesse e bloccate, ciascuna con le sue etichette e il suo ambito.
3. Controllare prima l'elenco dei blocchi. Un blocco senza etichette su qualsiasi autorizzazione che la tabella di destinazione accetta per questa operazione rifiuta subito la richiesta, qualunque sia il team su cui si trova.
4. Controllare l'elenco delle concessioni. La richiesta ha bisogno di almeno un'autorizzazione che la tabella di destinazione accetta per questa operazione. Su una risorsa operativa — un monitor, un incidente, una dashboard e simili — conta anche l'autorizzazione **All Operational Resources** corrispondente (Create, Read, Edit o Delete), a meno che non sia bloccata essa stessa.
5. Applicare l'ambito. Le concessioni con ambito Possedute restringono la query alle risorse possedute; quelle per etichette la restringono alle etichette corrispondenti. Se un'altra concessione per la stessa operazione è più ampia, vince quella più ampia. Una concessione con ambito Possedute e una per etichette per la stessa operazione, ad esempio su due team, raggiungono insieme le loro risorse: le risorse che portano una delle etichette e quelle che possiedi tu o il team della concessione Possedute. Un record senza etichette proprie, come una nota di un incidente, soddisfa una concessione per etichette quando uno dei record a cui appartiene porta una delle sue etichette. I record letti attraverso un record così lo seguono: le note di un caso di sicurezza sono raggiunte quando l'incidente che il caso nomina porta una delle etichette della concessione. Un'autorizzazione **All Operational Resources** limitata a etichette restringe allo stesso modo: raggiunge le risorse operative che portano una delle sue etichette, come farebbe l'autorizzazione propria della risorsa limitata alle stesse etichette. Una creazione si restringe allo stesso modo: un'autorizzazione a creare pagine di stato limitata a etichette crea solo pagine di stato che portano una delle sue etichette, e un'autorizzazione a creare note degli incidenti limitata a etichette aggiunge note solo agli incidenti che ne portano una, a meno che un'altra autorizzazione per la creazione raggiunga l'intero progetto; una creazione al di fuori di esse viene rifiutata con un messaggio che indica le etichette consentite. Un'autorizzazione a creare con ambito Possedute crea una risorsa con propri proprietari, come un monitor o una pagina di stato, solo per una persona, che ne diventa proprietaria, e una nota solo su un incidente di cui voi o uno dei vostri team siete proprietari. Una modifica delle etichette che porta un record si restringe allo stesso modo: con un'autorizzazione a modificarlo limitata a etichette, il record conserva almeno una di esse, a meno che un'altra autorizzazione a modificarlo raggiunga l'intero progetto, e una modifica che toglie l'ultima viene rifiutata con un messaggio che nomina le etichette consentite. Quando la vostra autorizzazione a creare un tipo di record raggiunge solo ciò che possedete, diventate proprietari di ciò che create prima che gli accada qualsiasi altra cosa, e se non potete diventarlo la creazione viene rifiutata senza lasciare nulla. Un incidente, un avviso o un episodio privato si restringe ancora: lo raggiungono solo le autorizzazioni dei team che ne sono proprietari, oltre a tutte quelle di una persona indicata come suo proprietario. Vedete [Incidenti, avvisi ed episodi privati](/docs/permissions/index#incidenti-avvisi-ed-episodi-privati).
6. Applicare i blocchi per etichette. Un blocco con etichette rifiuta la richiesta se la risorsa di destinazione ne porta una. Un blocco con etichette su un'autorizzazione **All Operational Resources** toglie le risorse che portano quelle etichette da ciò che quell'autorizzazione concede. Quando un record non ha etichette proprie, come una nota di un incidente o un annuncio di una pagina di stato, un blocco con etichette lo esclude dalle letture, dalle modifiche e dalle eliminazioni se un record a cui appartiene porta una di quelle etichette. Un elenco di record di tutti i vostri progetti insieme, come gli incidenti della vostra pagina iniziale, restringe i record di ciascun progetto secondo i vostri blocchi e le vostre concessioni in quel progetto. Un blocco con etichette su un'autorizzazione a creare rifiuta un nuovo record che porta una delle sue etichette o, se non ha etichette proprie, che appartiene a un record che ne porta una. Un blocco con etichette su un'autorizzazione a modificare vi impedisce di dare a un record una delle sue etichette o, se non ha etichette proprie, di collegarlo a un record che ne porta una.
7. Limitare modifiche ed eliminazioni a ciò che potete leggere. Una modifica o un'eliminazione è ristretta dalle vostre autorizzazioni di lettura oltre che dall'autorizzazione alla modifica: un record che non potete leggere — fuori dalle vostre etichette o dai vostri proprietari, o con un'etichetta che un blocco sulla lettura esclude — non è un record che potete modificare o eliminare, e un blocco senza etichette sulla lettura di un tipo di record toglie anche la sua modifica e la sua eliminazione. Un record letto attraverso un altro, come una nota di un incidente o un annuncio di una pagina di stato, si raggiunge solo attraverso un record che potete leggere: senza autorizzazione a leggere gli incidenti, un'autorizzazione sulle note non raggiunge alcuna nota, un blocco con etichette sulla lettura degli incidenti esclude le note degli incidenti che le portano, e quando la vostra autorizzazione a leggere gli incidenti ha l'ambito Possedute, un'autorizzazione sulle note raggiunge solo le note degli incidenti di cui voi o uno dei vostri team siete proprietari. Un record di questo tipo si crea anche solo sotto un record che potete leggere: una nota solo su un incidente che potete leggere, e un annuncio solo su pagine di stato che potete leggere, ciascuna di esse; indicarne uno che non potete leggere viene rifiutato come se non esistesse. Con un'autorizzazione che ha l'ambito Possedute, un annuncio si mette solo su pagine di stato di cui voi o uno dei vostri team siete proprietari, ciascuna di esse. Con un'autorizzazione simile, un collegamento tra due dispositivi di rete o due siti deve avere almeno un'estremità di cui voi o uno dei vostri team siete proprietari. Una modifica segue la stessa regola: un record spostato sotto un altro, come un annuncio messo su un'altra pagina di stato, va solo sotto un record che potete leggere, e ciò sotto cui si trova già resta com'è. I record che una creazione o una modifica elenca, come i monitor di un incidente o i servizi di un avviso, si attengono alla vostra autorizzazione a leggerli quando ne avete una, e in ogni caso a un blocco con etichette sulla loro lettura: un record al di fuori di essi viene rifiutato come se non esistesse, mentre uno che il record elenca già resta. L'unico record che una creazione o una modifica nomina in un campo a sé, come il monitor di un avviso o il monitor che una pagina di stato mostra, segue la stessa regola, e così i record che un modello compila, come i monitor e le pagine di stato che un modello di incidente aggiunge a un incidente dichiarato a partire da esso; le sonde globali e gli agenti IA di OneUptime restano aperti a tutti i progetti. Una modifica o un'eliminazione di un singolo record, indicato con il suo ID, che non raggiunge nulla riceve la stessa risposta di un record inesistente (`404`) quando non potete leggerlo, e viene rifiutata quando potete leggerlo ma non modificarlo. Una lettura di un singolo record tramite il suo ID risponde `404` allo stesso modo quando il record non esiste o non potete leggerlo.

Ogni campo di un record si legge con l'autorizzazione di lettura del record stesso: un'autorizzazione per un altro tipo di record non lo apre mai. Alcuni campi sono volutamente più ristretti. I segreti li leggono solo le persone che possono modificare o amministrare il record a cui appartengono, come le chiavi delle richieste in arrivo e delle email in arrivo di un monitor e la chiave del suo agente server, o le chiavi webhook e delle email in arrivo di un flusso di lavoro. Guardare la registrazione di una riproduzione di sessione richiede **Watch Session Replays**, non solo **List Session Replays**. La telemetria si legge segnale per segnale: **Read Logs** legge i log, **Read Traces** legge le trace e **Read Metrics** legge le metriche, grafici delle metriche compresi.

I campi seguono la stessa regola. Un blocco senza etichette sull'autorizzazione di un campo toglie quel campo, e su una risorsa operativa l'autorizzazione **All Operational Resources** corrispondente apre ogni campo che può aprire chiunque possa leggere o modificare il record — ma non un campo volutamente più ristretto, come una chiave segreta.

Un'impostazione che contiene credenziali la nomina solo chi può leggerla. Una creazione o una modifica nomina un server SMTP, un fornitore di chiamate e SMS, credenziali SNMP, una connessione per videochiamate, una chiave API o un server MCP esterno — come il server SMTP con cui una pagina di stato invia email — solo quando potete leggere quel tipo di impostazione; una che non potete leggere viene rifiutata come se non esistesse, mentre un record conserva quella che nomina già. Cercare numeri da acquistare presso un fornitore di chiamate e SMS, o elencare i numeri che possiede, richiede la stessa lettura. Un passo del flusso di lavoro agisce come un Amministratore del progetto ma non riceve mai in prestito la lettura di un'impostazione che contiene credenziali: non ne nomina nessuna; deve farlo una persona che può leggerle.

La stessa regola decide tutto il resto che chiede se detenete un'autorizzazione: le azioni che non sono una semplice lettura o scrittura — aggiungere credito per SMS, chiamate o IA, pagare una fattura o testare una regola di notifica — e i pulsanti che OneUptime vi mostra. Un pulsante che non potete usare appare bloccato e dice perché; quando il motivo è un blocco su uno dei vostri team, nomina l'autorizzazione bloccata.

Gli aggiornamenti in tempo reale seguono la stessa regola. Quando un record viene creato, modificato o eliminato, OneUptime avvisa le pagine aperte delle persone che possono leggere quel record, e nessun altro. Ciò che limita ciò che potete leggere limita anche i vostri aggiornamenti in tempo reale: etichette, proprietari, un blocco con etichette, un incidente privato o la conversazione IA di qualcun altro. Quando una modifica vi toglie un record, ad esempio rendendolo privato, vengono avvisate anche le vostre pagine aperte, così smettono di mostrarlo. Una modifica delle vostre autorizzazioni, un blocco o il fatto di non essere più master admin raggiunge subito le vostre pagine aperte.

Gli aggiornamenti in tempo reale terminano anche con l'accesso che li ha aperti. Disconnettersi, cambiare la password o essere bloccati interrompe subito gli aggiornamenti in tempo reale delle vostre pagine aperte. Una pagina aperta rinnova il suo accesso ogni 15 minuti e riprende i suoi aggiornamenti in tempo reale; quando l'accesso non può essere rinnovato, vi porta alla pagina di accesso. Un progetto che richiede l'SSO invia aggiornamenti in tempo reale solo alle pagine che hanno effettuato l'accesso con l'SSO, come per tutto il resto.

Ogni utente che ha effettuato l'accesso detiene inoltre un piccolo insieme di autorizzazioni automatiche che coprono cose come leggere il proprio profilo e le proprie regole di notifica. Non sono autorizzazioni di amministrazione e non danno accesso ai dati di nessun altro.

Le autorizzazioni risolte vengono memorizzate nella cache per utente e progetto, e aggiornate quando cambiano l'appartenenza ai team o le autorizzazioni dei team. Se cambiate le autorizzazioni e un utente non vede subito il cambio, chiedetegli di ricaricare.

### Incidenti, avvisi ed episodi privati

Un incidente, un avviso o un episodio contrassegnato come privato è visibile solo ai suoi proprietari — le persone indicate come suoi proprietari e i membri dei suoi team proprietari che hanno accettato l'invito — e ai Proprietari del progetto e agli Amministratori del progetto.

Un record di questo tipo si modifica solo con le autorizzazioni dei team che ne sono proprietari e delle persone indicate come suoi proprietari. Chi è indicato come proprietario agisce su di esso con tutte le autorizzazioni che detiene. Chiunque altro agisce su di esso solo con le autorizzazioni dei propri team che ne sono proprietari, ciascuna con il proprio ambito e le proprie etichette: l'autorizzazione di un altro team non raggiunge nessun record privato di cui quel team non sia proprietario. Questo vale per tutto ciò che si fa sul record e su ciò che gli appartiene — modificarlo, cambiarne lo stato, le note, i proprietari, i ruoli, le etichette, gli avvisi collegati, i membri dell'episodio e le chiamate, ed eliminarlo — dalla dashboard, dall'API, dalle azioni in blocco, da Slack, da Microsoft Teams o da OneUptime AI. I Proprietari del progetto e gli Amministratori del progetto modificano ogni record privato, e una chiave API lo fa solo con `ProjectOwner` o `ProjectAdmin`.

| Chi è nel team 1 e nel team 2 | Un incidente privato del team 2 | Un incidente pubblico del team 2 |
| --- | --- | --- |
| Il team 1 ha `ProjectMember`, il team 2 ha `Viewer` | Lo vede e non modifica nulla | Lo modifica tramite il team 1 |
| Il team 1 ha `IncidentMember` con ambito Possedute, il team 2 ha `Viewer` | Lo vede e non modifica nulla | Lo vede e non modifica nulla |
| Il team 2 ha anche `IncidentMember` | Lo modifica tramite il team 2 | Lo modifica tramite l'uno o l'altro team |

Un team proprietario di record privati ma senza autorizzazioni, usato solo per raggruppare persone, permette ai suoi membri di vederli e di non modificarne nessuno. Nella pagina di un record privato, una modifica che i team proprietari della persona non possono fare è bloccata e dice perché. Per permettergliela, date l'autorizzazione a un team proprietario, rendete proprietario un team che la detiene o rendete proprietaria la persona.

Ciò che si fa a proposito di un record privato segue la stessa regola: avvisare qualcuno al riguardo (**Esegui policy di reperibilità**, **Chiama ora** e gli avvisi da Slack, Microsoft Teams, Mattermost o OneUptime AI), avviare un runbook per esso o far avanzare quell'esecuzione, e approvare, provare a vuoto o scartare una correzione che OneUptime AI ha proposto per esso. Ogni azione richiede il proprio permesso, come attivare le politiche di reperibilità o avviare esecuzioni di runbook, e su un record privato lo prestano solo i team che ne sono proprietari, oltre alle persone indicate come suoi proprietari. Chiunque altro viene rifiutato con il motivo, e nulla viene avvisato, eseguito o modificato.

Ciò che si fa e si invia a proposito di un record privato è letto solo da chi può leggere il record: le sue esecuzioni delle politiche di reperibilità, le sue esecuzioni di runbook, le correzioni proposte per esso e i log di email, SMS, chiamate, notifiche push, messaggi di chat, webhook e richieste all'IA che OneUptime ha inviato al riguardo. Le persone avvisate al riguardo vedono comunque il loro avviso.

Eliminando un record privato si elimina tutto questo insieme a esso, in qualunque modo venga eliminato: uno alla volta o molti insieme, dalla dashboard, dall'API, da Terraform o da MCP, con la conservazione dei record risolti o insieme al suo progetto. Le esecuzioni di runbook e le correzioni vengono eliminate con l'incidente o l'avviso a cui sono collegate, privato o no.

I comandi che un Runner ha eseguito per un'esecuzione di runbook o una correzione, con ciò che hanno stampato, li legge solo chi può leggere l'esecuzione o la correzione. Vengono eliminati con l'esecuzione. I comandi di una correzione eliminata restano, come traccia di ciò che è stato eseguito sulla vostra infrastruttura, e li leggono solo i Proprietari del progetto e gli Amministratori del progetto. I comandi che OneUptime AI ha eseguito per il proprio lavoro seguono quel lavoro. Quelli di una chat, in Chiedi all'IA o nella conversazione IA di un incidente o di un avviso, li legge solo la persona che ha chiesto, non i Proprietari del progetto né gli Amministratori del progetto, e nessuno una volta eliminata la chat. Quelli di un'indagine li legge chi può leggere l'incidente o l'avviso esaminato e, una volta eliminato quel record, solo i Proprietari del progetto e gli Amministratori del progetto. Una chiave API non legge i comandi di nessuna chat.

Anche il lavoro di OneUptime AI nel codice segue un incidente o un avviso privato. Le attività di Code avviate dalla sua indagine o da una delle sue correzioni, le loro risposte e le pull request che hanno aperto le legge solo chi può leggere il record, negli elenchi, filtri, ricerche e conteggi di Code come nella pagina di un'attività, e, una volta eliminato il record, solo i Proprietari del progetto e gli Amministratori del progetto. Aprire una pull request da un record privato, con **Apri la pull request di correzione**, con **Apri una pull request al codice** sotto una delle sue correzioni o per una delle azioni da intraprendere del suo post-mortem, richiede ciò che richiede approvare le sue correzioni, tramite i team che ne sono proprietari, oltre alle persone indicate come suoi proprietari. Chiunque altro viene rifiutato con il motivo, e nella pagina del record quei pulsanti sono bloccati e dicono perché. Chiunque abbia accesso al repository legge la pull request, quindi quella di un record privato dice cosa fa la modifica e nulla del record, né il suo titolo né l'analisi dell'indagine. Un Runner precedente a questa modifica non riceve una correzione del genere, e l'attività non riesce chiedendo di aggiornare il Runner.

Anche il lavoro che contiene soltanto un incidente o un avviso privato lo segue: un'attività di Code chiesta con il record come contesto o a cui una risposta lo ha aggiunto, l'attività di un'azione da intraprendere di un post-mortem e una pull request che OneUptime AI ha aperto dalla conversazione IA del record o da Chiedi all'IA su di esso. Ognuno lo legge solo chi può leggere ogni record che contiene e, una volta eliminato uno di essi, solo i Proprietari del progetto e gli Amministratori del progetto. La richiesta per l'azione da intraprendere di un incidente privato nomina l'incidente solo con il suo numero e chiede a OneUptime AI di lasciarlo fuori dalla pull request.

Ciò che OneUptime AI ha conservato, o a cui una risposta ha aggiunto in seguito un record privato, segue il record com'è ora:

- La revisione di produzione di una pull request mostra, conta e nomina solo gli incidenti che puoi leggere ora. I punti di OneUptime AI sugli altri vengono omessi. Il commento già pubblicato sulla pull request resta com'era.
- Una pull request che OneUptime AI apre da una chat contiene anche gli incidenti e gli avvisi che la chat ha aperto uno per uno, e quelli di un elenco di cui la pull request cita il titolo.
- La correzione di un'eccezione, la pull request di correzione di un'indagine, la correzione delle prestazioni di una traccia, la pull request verso il codice di una correzione e la correzione in corso di un insight IA o di una funzione in Profili dicono che un'attività è nascosta quando contiene un incidente o un avviso privato che non puoi aprire. Non ne mostrano né l'avanzamento né la pull request.

Un record che nomina un record privato senza farne parte, come un problema di Data Security, un caso di sicurezza, un invio di modulo, una registrazione di sessione, o un avviso o un incidente pubblico in un episodio privato, viene letto come prima. Solo chi può leggere il record privato vi vede il titolo e gli altri campi: per chiunque altro un filtro su di essi non lo trova, e un elenco che lo nomina non può essere ordinato in base a essi.

I flussi di lavoro non agiscono sui record privati. I passaggi di un flusso di lavoro agiscono come Amministratore del progetto, ma non ricevono mai in prestito la sua vista su incidenti, avvisi ed episodi privati: non ne trovano, non ne modificano e non vi aggiungono nulla, e un flusso di lavoro non parte da uno di essi né da qualcosa che gli appartiene. Vedi [Cosa possono fare i passaggi di un flusso di lavoro](/docs/workflows/configuration#cosa-possono-fare-i-passaggi-di-un-flusso-di-lavoro).

### Regole che appartengono a dei team

Una regola di reperibilità per incidenti o avvisi, una regola di reperibilità per episodi, una regola dei proprietari degli incidenti e una regola di notifica di Slack o Microsoft Teams possono appartenere a dei team. Una regola che non appartiene a nessun team è del progetto: la modificano tutti coloro i cui permessi consentono di modificare le regole di quel tipo. Una regola che appartiene a dei team viene modificata ed eliminata solo con i permessi dei team a cui appartiene, e dai Proprietari del progetto e dagli Amministratori del progetto. Chiunque possa leggere le regole continua a leggerla e vede a quali team appartiene.

Scegli i team nel modulo della regola, in **Team responsabili** sotto **Altri campi**. Sceglierli richiede il permesso sui team del tipo di regola, ad esempio `CreateIncidentOnCallRuleOwningTeam`, che hanno i Proprietari del progetto e gli Amministratori del progetto. Aggiungere o togliere i team di una regola modifica la regola: una volta che una regola appartiene a dei team, solo quei team e i Proprietari del progetto e gli Amministratori del progetto cambiano a chi appartiene. In un elenco di regole, una regola che appartiene solo ad altri team è per te di sola lettura: le sue azioni di modifica ed eliminazione sono bloccate e indicano i team a cui appartiene.

Il permesso di ogni team raggiunge le regole che appartengono a quel team. Chi fa parte di due team, uno che può modificare le regole di reperibilità e uno che può solo leggerle, modifica ogni regola che non appartiene a nessun team e le regole del primo team, e legge soltanto le regole che appartengono solo al secondo. Una chiave API modifica una regola che appartiene a dei team solo con `ProjectOwner` o `ProjectAdmin`; un passaggio di un flusso di lavoro agisce come Amministratore del progetto. Tramite l'API e Terraform, i team responsabili di una regola sono record a sé, ad esempio `oneuptime_incident_on_call_rule_owning_team`.

## Ricette

**Un team che si limita a osservare.** Create il team con **Visualizzatore** sotto **Accesso**. Solo per alcune aree, scegliete **Scegli le autorizzazioni più tardi** e aggiungete i ruoli `*Viewer` per area che deve vedere.

**Ingegneri di reperibilità che gestiscono i propri servizi.** Date al team `MonitorAdmin`, `IncidentMember` e `OnCallMember` con ambito **Possedute**, poi aggiungete il team come proprietario dei monitor, delle policy di reperibilità e delle pianificazioni che gestisce. Ciò che le sue persone creano con queste autorizzazioni è già loro.

**Collaboratori esterni tenuti lontani dalla produzione.** Date al team i ruoli di cui ha bisogno con ambito **Tutti**, poi aggiungete un'**autorizzazione bloccata** (sotto **Altre impostazioni** nella pagina Autorizzazioni del team) per le capacità sensibili, limitata all'etichetta `Production`.

**Una pipeline CI che segnala solo i deploy.** Create una chiave API con **Scegli le autorizzazioni più tardi**, poi aggiungete nella sua pagina solo le autorizzazioni granulari di cui ha bisogno — nessun ruolo.

**Qualcuno che non deve modificare la fatturazione né vedere le fatture.** Dategli `ProjectMember`, non `ProjectAdmin`: un Amministratore del progetto non può cambiare il piano, i metodi di pagamento né i saldi, ma legge e scarica le fatture. Per far leggere le pagine di fatturazione senza modificare nulla, dategli `BillingViewer`.

Quando l'accesso non è quello che vi aspettate:

:::details Qualcuno non vede o non può modificare qualcosa che dovrebbe
Verificate che abbia accettato l'invito: un membro del team in attesa non ha autorizzazioni. Poi aprite ciascuno dei suoi team: un blocco senza etichette su qualsiasi team toglie la capacità, e un ambito **Possedute** o per etichette raggiunge solo le risorse possedute o etichettate. Un pulsante bloccato nomina l'autorizzazione che richiede, o il blocco che lo rifiuta. Su un incidente, un avviso o un episodio privato contano solo le autorizzazioni dei team che ne sono proprietari e quelle delle persone indicate come suoi proprietari: vedete [Incidenti, avvisi ed episodi privati](/docs/permissions/index#incidenti-avvisi-ed-episodi-privati).
:::

:::details Qualcuno può fare più del previsto
Il suo accesso è l'unione di tutti i team di cui fa parte, quindi cercate una concessione in ogni team, compresi **Admin** e **Owners**. Per togliere una capacità qualunque cosa concedano i suoi team, aggiungete un'autorizzazione bloccata su uno dei suoi team.
:::

## Prossimi passi

:::cards
- [Riferimento delle autorizzazioni](/docs/permissions/reference): Ogni ruolo e ogni autorizzazione granulare, generati dal codice sorgente di OneUptime.
- [SSO](/docs/identity/sso): Fate accedere le persone con il vostro identity provider.
- [SCIM](/docs/identity/scim): Create utenti e appartenenze ai team dal vostro identity provider.
- [Riferimento dell'API](/docs/api-reference/api-reference): Chiamate l'API con una chiave API e le sue autorizzazioni.
:::
