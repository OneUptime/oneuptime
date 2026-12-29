# Stati e gravità degli incidenti

Ogni incidente porta due classificazioni: uno **stato**, che dice a che punto è la vostra risposta, e una **gravità**, che dice quanto fa male. Questa pagina spiega che cosa fa ogni stato, come aggiungere i vostri e come vengono ordinate le gravità — per chi configura gli incidenti, o vuole sapere perché uno ha avvisato o no, si è risolto o no, o è comparso o no su una pagina di stato.

:::cards
- [Aggiungere i vostri stati](#aggiungere-i-vostri-stati): Modellate la vostra risposta, e vedete come conta ogni stato.
- [Che cosa fa il riconoscimento](#che-cosa-fa-il-riconoscimento): Gli avvisi si fermano e lo SLA viene segnato come con risposta.
- [Che cosa fa la risoluzione](#che-cosa-fa-la-risoluzione): I monitor vengono restituiti e lo SLA viene chiuso.
- [Informare gli iscritti](#informare-gli-iscritti-alla-pagina-di-stato-di-un-cambio-di-stato): I controlli che un cambio di stato supera prima che una pagina di stato ne venga informata.
:::

## Come funziona

Nella dashboard, stati e gravità si somigliano — entrambi compaiono come etichette colorate nell'elenco degli incidenti e come un punto colorato prima del nome ovunque ne scegliete uno, ed entrambi sono elenchi del progetto che potete rinominare e ricolorare. Fanno però lavori molto diversi.

Gli stati governano il comportamento. Tre flag booleani sulle righe degli stati, insieme all'ordine degli stati, decidono quali incidenti contano come attivi, quali pulsanti compaiono nell'intestazione dell'incidente, quando si ferma l'orologio dello SLA e quando l'incidente sparisce dalla vostra pagina di stato. Le gravità da sole non governano nulla — sono etichette che descrivono l'impatto, e su cui altre regole possono basarsi.

```mermaid title="Gli incidenti scendono soltanto lungo l'elenco; la posizione di uno stato decide come conta"
flowchart TB
    subgraph open["Conta come non riconosciuto"]
        identified["Identified"]
    end
    subgraph working["Conta come riconosciuto"]
        acknowledged["Riconosciuto"]
        mitigated["Mitigated (personalizzato)"]
    end
    subgraph done["Conta come risolto"]
        resolved["Risolto"]
        closed["Closed (personalizzato)"]
    end
    identified --> acknowledged
    acknowledged --> mitigated
    mitigated --> resolved
    resolved --> closed
    identified -. "saltare avanti" .-> resolved
```

Il modello `IncidentState` ha `name`, `description`, `color` e `order`, più tre booleani: `isCreatedState`, `isAcknowledgedState` e `isResolvedState`. Tutto ciò che il prodotto fa con gli stati si basa su quei booleani e su `order` — mai sul nome dello stato. Ecco perché potete rinominare **Risolto** in «Closed» senza rompere nulla: il flag resta sulla riga.

Il modello `IncidentSeverity` ha `name`, `description`, `color` e `order`, e nient'altro. Non ci sono flag. Nulla in OneUptime tratta di per sé **Incidente critico** diversamente da **Incidente minore** — la gravità conta solo dove le fate puntare qualcosa, come il criterio di corrispondenza **Gravità degli incidenti** di una regola di reperibilità.

Qualche regola veloce:

- **Scegliete la gravità per comunicare l'impatto** — compare nell'elenco degli incidenti, nella **Panoramica** dell'incidente, ed è un campo obbligatorio quando dichiarate un incidente.
- **Scegliete gli stati per modellare il vostro processo** — i passaggi di risposta che percorrete davvero, nell'ordine in cui li percorrete.
- **Non codificate l'urgenza negli stati** — uno stato chiamato «Critical» non avviserebbe nessuno. Lo fa la gravità insieme a una regola di reperibilità.

> [!TIP]
> Entrambi gli elenchi vengono creati con il vostro progetto, ed entrambi si modificano in **Incidenti → Impostazioni**. Quella sezione del menu laterale di Incidenti è ripiegata per impostazione predefinita, quindi espandete **Impostazioni** prima di cercarli.

## Gli stati predefiniti

Con il progetto vengono creati tre stati, in quest'ordine. La creazione è idempotente — uno stato viene aggiunto solo quando non ne esiste già uno con quel nome.

| Stato              | `order` | Flag                  | Colore    | Che cosa significa                                 |
| ------------------ | ------- | --------------------- | --------- | -------------------------------------------------- |
| **Identificato**     | `1`     | `isCreatedState`      | `#fd625e` | Lo stato in cui finiscono i nuovi incidenti.       |
| **Riconosciuto**   | `2`     | `isAcknowledgedState` | `#ffbf53` | Qualcuno ha preso in carico l'incidente.           |
| **Risolto**        | `3`     | `isResolvedState`     | `#2ab57d` | L'incidente è finito e smette di contare come attivo. |

> [!NOTE]
> Il primo stato si chiama **Identificato**, anche se diverse descrizioni nel prodotto lo chiamano ancora stato «created». Quando una documentazione o un tooltip dice «stato di creazione», intende lo stato che porta `isCreatedState` — in un progetto nuovo, è **Identificato**.

## Che cosa fa davvero ogni flag di stato

| Flag                  | Scopo                                                                                                                                                                                                |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | Lo stato che riceve un incidente quando nessuno ne ha scelto uno — a meno che il progetto non faccia partire riconosciuti gli incidenti dichiarati a mano e uno dichiarato a mano non attivi alcuna policy di reperibilità: vedete [Incidenti dichiarati a mano](#incidenti-dichiarati-a-mano). Se nessuno stato del progetto porta questo flag, la creazione di un incidente fallisce con un errore che vi chiede di aggiungere uno stato di creazione dell'incidente dalle impostazioni. |
| `isAcknowledgedState` | Contrassegna lo stato riconosciuto del progetto: quello in cui **Riconosci** porta un incidente e da cui prende nome il riquadro statistico del riconoscimento. Un incidente in questo stato, in qualsiasi stato successivo, o risolto, è riconosciuto — **Riconosci** non gli viene più offerto, la reperibilità smette di avvisare per lui e il suo SLA viene segnato come con risposta. |
| `isResolvedState`     | Contrassegna lo stato risolto del progetto: quello in cui **Risolvi** porta un incidente e che mostra il riquadro statistico della risoluzione. Un incidente in questo stato, o in qualsiasi stato successivo, è risolto — esce da **Incidenti attivi** e dalla sezione attiva di una pagina di stato, e il suo SLA viene segnato come risolto. |

Un progetto ha un solo stato con ciascun flag. I tre stati contrassegnati portano l'etichetta **Integrato** nella pagina delle impostazioni; passateci sopra con il mouse (o raggiungetela con Tab) per leggere che cosa fa OneUptime con quello stato. Possono essere rinominati, ricolorati e trascinati, ma:

- **Mantengono il loro ordine.** Lo stato di creazione viene prima di quello riconosciuto, e quello riconosciuto prima di quello risolto. Un trascinamento che lo romperebbe — **Risolto** sopra **Riconosciuto**, ad esempio — viene rifiutato, le righe tornano al loro posto e la pagina dice perché.
- **Non possono essere eliminati.** Il loro **Elimina** resta nel menu della riga, bloccato, con il motivo. Un'eliminazione di massa li salta e li elenca come non eliminati. Anche l'API si rifiuta di eliminare l'ultimo stato di creazione, riconosciuto o risolto di un progetto.
- **Mantengono il loro flag, e nessun altro stato lo riceve.** Una modifica inviata tramite l'API, Terraform o un flusso di lavoro che toglierebbe il flag, o lo darebbe anche a un altro stato, viene rifiutata, spiegando il perché: rinominate invece lo stato che lo ha. In un progetto che ha già due stati con lo stesso flag, conta il primo nell'ordine. Entrambi possono ancora essere rinominati, ricolorati e spostati, e a uno dei due si può togliere il flag.

Poiché l'interfaccia legge i nomi degli stati in modo dinamico, rinominare uno stato cambia ciò che vedete ovunque — i riquadri statistici (**Riconosciuto dopo** e **Risolto dopo** con i nomi predefiniti), la conferma **Segna l'incidente come …** di uno stato personalizzato e l'etichetta nell'elenco degli incidenti seguono il nome che avete dato alla riga.

## Incidenti dichiarati a mano

Ogni nuovo incidente parte nel vostro stato di creazione e lì aspetta di essere riconosciuto. Quando ne dichiarate uno voi stessi, di solito siete voi a rispondere: ne diventate il Comandante dell'incidente mentre lo dichiarate, e riconoscerlo è solo un clic in più. Un progetto può invece far partire quegli incidenti già riconosciuti.

:::steps
1. Aprite **Incidenti → Impostazioni → Stati e gravità → Stato incidente** (`/dashboard/{projectId}/incidents/settings/state`).
2. Sotto l'elenco degli stati, attivate **Avvia gli incidenti dichiarati manualmente come confermati**. L'interruttore si salva non appena lo cambiate.
:::

È disattivato in ogni progetto finché non lo attivate, quindi un aggiornamento non cambia mai chi viene avvisato. Solo i Proprietari del progetto e gli Amministratori del progetto possono cambiarlo; per tutti gli altri l'interruttore è bloccato e dice quale permesso serve.

Finché è attivo, un incidente dichiarato a mano — con **Dichiara incidente**, ovunque lo apriate, o con il modulo dell'incidente in Slack o Microsoft Teams — parte nel vostro stato riconosciuto quando valgono entrambe queste condizioni:

- **Non gli viene scelto alcuno stato**, né da voi né dal modello da cui viene dichiarato. Uno stato scelto ha la precedenza, come sempre.
- **Non attiva alcuna policy di reperibilità**, né scelta da voi né proveniente dal suo modello. Scegliete una policy e l'incidente parte nel vostro stato di creazione, come prima, così la policy avvisa le sue persone.

Partendo riconosciuto, non avvisa nessuno: come per ogni incidente [dichiarato già riconosciuto](/docs/incidents/declaring-incidents#dichiarato-già-riconosciuto-o-risolto), non viene eseguita alcuna policy di reperibilità, nemmeno una aggiunta da una regola di reperibilità. Il suo SLA parte già segnato come con risposta, e il suo tempo di riconoscimento è zero, un valore che rientra anche nel vostro MTTA.

**Dichiara incidente** lo dice prima che dichiariate: sotto **Stato iniziale**, sotto **Policy di reperibilità** finché non ne è scelta nessuna, e nel riepilogo, che allora elenca sempre **Stato iniziale**. Non compila mai **Stato iniziale** al posto vostro: uno stato scelto lì ha la precedenza, quindi le policy di reperibilità che scegliete nell'ultimo passaggio non avviserebbero nessuno. Slack e Microsoft Teams lo dicono sotto le loro policy di reperibilità, e nel messaggio che conferma l'incidente.

Gli incidenti che nessuno dichiara a mano — aperti da monitor o da regole di incidente degli avvisi, tramite l'API, Terraform, flussi di lavoro o moduli, da un caso di sicurezza, o da OneUptime AI — partono nel vostro stato di creazione, come prima. Tramite l'API, l'interruttore è il campo `startIncidentsDeclaredByHandAcknowledged` del progetto.

## Aggiungere i vostri stati

Uno stato che aggiungete è un passaggio della vostra risposta che i tre predefiniti non nominano: «Investigating», «Mitigated», «Monitoring», «Closed».

:::steps
### Aprire l'elenco degli stati

Andate in **Incidenti → Impostazioni → Stati e gravità → Stato incidente**. La scheda **Stati incidente** elenca i vostri stati nel loro ordine, una riga ciascuno: una maniglia per trascinarlo, il suo colore e il suo nome, come **Conta come** un incidente in esso, e la sua descrizione. La frase sotto il titolo lo dice chiaramente: gli incidenti scendono soltanto lungo questo elenco.

### Creare lo stato

Fate clic su **Crea: Stato incidente**, nell'intestazione della scheda, e compilate il modulo (campi qui sotto). Il nuovo stato viene aggiunto **appena sopra lo stato risolto** — dove sta la maggior parte degli stati, e mai sotto, dove conterebbe silenziosamente come risolto.

### Trascinarlo al suo posto

Trascinate una riga per la sua maniglia per spostarla. Il nuovo ordine viene salvato quando la rilasciate; non c'è un numero d'ordine da digitare. Da tastiera, mettete il fuoco sulla maniglia, premete Spazio, spostatela con le frecce e premete di nuovo Spazio. La colonna **Conta come** si aggiorna quando rilasciate la riga.
:::

**Modifica** apre lo stesso modulo della creazione. L'ID dello stato si trova sotto **Mostra ID** nel menu della riga.

| Campo           | Obbligatorio | Che cosa fa                                                                                                                                                                                                                                                        |
| --------------- | ------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Nome**        | Sì           | Almeno due caratteri. Il testo segnaposto suggerisce qualcosa come «Investigating».                                                                                                                                                                                |
| **Descrizione** | No           | Testo libero che spiega quando un incidente si trova in questo stato.                                                                                                                                                                                              |
| **Colore**      | Sì           | Già scelto all'apertura del modulo: un colore che nessuno degli stati dell'elenco usa ancora, così un nuovo stato non esce mai dello stesso rosso di quello sopra. Sceglietene un altro dalla fila di colori con nome (Rosso, Arancione, Verde lime, Verde, Verde acqua, Blu, Indaco, Viola, Magenta, Rosa), oppure usate **Colore personalizzato** per un colore del marchio esatto come `#fd625e`. |
| **Solo per gli incidenti con queste etichette** | No | Sotto **Altri campi**, per uno stato che avete aggiunto. Con delle etichette, lo stato viene proposto solo sugli incidenti che ne hanno una; vuoto, su tutti gli incidenti. Vedete [Limitare uno stato ad alcuni incidenti](#limitare-uno-stato-ad-alcuni-incidenti). |

Il colore tinge l'etichetta dello stato e il punto prima del suo nome in ogni selettore di stato: i moduli di dichiarazione e di modello, l'azione di massa **Cambia stato**, il menu degli stati nell'intestazione e le condizioni di regole e filtri. Ognuno di quei selettori elenca gli stati nell'ordine in cui li mette questa pagina.

Non potete impostare i tre flag da questo modulo — appartengono alle righe predefinite. Uno stato che aggiungete è quindi uno stato senza flag, il che ha tre conseguenze da tenere presenti:

- **La sua posizione decide come conta.** La colonna **Conta come** lo mostra, e cambia mentre trascinate: sopra lo stato riconosciuto un incidente in esso è **Non riconosciuto**; dallo stato riconosciuto in giù conta come **Riconosciuto**, quindi le policy di reperibilità smettono di inoltrarlo; dallo stato risolto in giù conta come **Risolto**, quindi le pagine di stato smettono di mostrarlo come attivo.
- **Sopra lo stato risolto, mantiene l'incidente attivo.** **Incidenti attivi** contiene gli incidenti il cui stato attuale si trova sopra lo stato risolto, quindi uno stato che aggiungete lì mantiene l'incidente nell'elenco attivo e nel contatore della barra laterale. Uno stato trascinato sotto lo stato risolto conta come risolto ovunque — negli elenchi attivi, nelle pagine di stato, nei promemoria e nello SLA — e farvi passare un incidente da **Risolto** non è una seconda risoluzione.
- **Ci portate un incidente dall'intestazione.** Una volta riconosciuto l'incidente, il pulsante principale dell'intestazione è lo stato successivo nel vostro ordine: uno stato vostro sopra quello risolto appare come **Segna come `<state name>`**, con **Risolvi** accanto. La freccia del pulsante principale elenca ogni altro stato dopo quello attuale, sotto **Cambia stato in**. La conferma si intitola **Segna l'incidente come `<state name>`** con un pulsante di invio **Segna come `<state name>`**.

> [!TIP]
> Una forma comune è un passaggio di mitigazione tra lo stato riconosciuto e quello risolto — create «Mitigated» e finisce appena sopra **Risolto**, dopo **Riconosciuto**, contando come riconosciuto. Per un passaggio di triage prima che qualcuno abbia riconosciuto l'incidente, trascinatelo sopra **Riconosciuto**.

> [!NOTE]
> Su OneUptime Cloud, aggiungere o modificare stati e gravità degli incidenti richiede il piano **Growth** o superiore. Ogni piano può leggerli, usarli ed eliminare quelli che avete aggiunto.

## Limitare uno stato ad alcuni incidenti

Alcuni passaggi appartengono a un solo tipo di incidente: «Autorità informata» significa qualcosa per una violazione dei dati e nulla per una pagina lenta. Date un'etichetta a uno stato del genere e verrà proposto solo sugli incidenti che hanno quell'etichetta.

:::steps
### Etichettare gli incidenti

Chi dichiara l'incidente può scegliere l'etichetta, oppure la aggiunge una regola: in **Incidenti → Regole → Regole etichette**, una regola può corrispondere a un incidente per il titolo, la gravità, i monitor, le loro etichette o il loro **Tipo di monitor**. Vedete [Regole per etichette e proprietari](/docs/configuration/label-and-owner-rules).

### Dare l'etichetta allo stato

Andate in **Incidenti → Impostazioni → Stati e gravità → Stato incidente** e modificate lo stato. Sotto **Altri campi**, scegliete l'etichetta in **Solo per gli incidenti con queste etichette**; se le etichette sono diverse, a un incidente ne basta una. L'elenco mostra ora la colonna **Proposto su** con le etichette di ogni stato, oppure **Tutti gli incidenti** per uno stato che non ne ha.
:::

A un incidente senza l'etichetta lo stato non viene più proposto: né dai pulsanti e dalla barra di avanzamento della sua pagina, né da **Cambia stato** nell'elenco, né nella sua cronologia, né in Slack, Microsoft Teams, Mattermost o nell'app mobile. Una modifica in blocco lascia un incidente del genere com'è e dice perché. Quando dichiarate un incidente, **Stato iniziale** propone lo stato non appena avete scelto l'etichetta.

- **Gli stati integrati valgono per tutti gli incidenti.** Riconoscere e risolvere, a mano o automaticamente, funziona da qualsiasi stato.
- **Un incidente resta nello stato in cui si trova**, anche se perde l'etichetta, e prosegue da lì.
- **I filtri elencano ancora tutti gli stati**, così trovate gli incidenti in ognuno di essi.
- **Un episodio segue le proprie etichette**, che una regola della scheda **Regole degli episodi** può aggiungere. I suoi incidenti cambiano stato con lui, qualunque etichetta abbiano.
- **Se eliminate l'etichetta**, sparisce anche dallo stato. Uno stato rimasto senza etichette viene di nuovo proposto su tutti gli incidenti.
- **Le etichette decidono che cosa viene proposto, non che cosa è permesso.** L'API, Terraform e i flussi di lavoro possono portare un incidente in qualsiasi stato successivo. Nell'API, le etichette sono il campo `onlyForLabels` dello stato.

## L'ordine è un vincolo reale, non una preferenza di visualizzazione

L'ordine viene applicato quando viene scritto un cambio di stato, non solo quando viene disegnato l'elenco. Un'unica regola vale per ogni cambio di stato di un incidente, di un avviso, di un episodio di incidenti o di avvisi e di un evento di manutenzione, chiunque lo faccia — la dashboard, Slack, Microsoft Teams, l'API, Terraform, un flusso di lavoro o OneUptime stesso — e sia che venga inviato come riga della cronologia degli stati del record sia come aggiornamento del suo stato attuale:

- **Le transizioni all'indietro vengono rifiutate.** Portare un incidente in uno stato che viene prima del suo stato attuale nell'ordine fallisce con un errore che nomina entrambi gli stati: «Incident cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states.» Un episodio è vincolato alla stessa regola degli incidenti che raggruppa, con un proprio messaggio di errore («Episode cannot transition to …»), quindi un episodio risolto non viene riportato a uno stato precedente — né, attraverso di esso, i suoi incidenti. Un aggiornamento che riporterebbe indietro un record viene rifiutato prima che venga salvato qualsiasi cosa.
- **Riselezionare lo stato attuale viene rifiutato.** Mettere un incidente nello stato in cui si trova già fallisce con «Incident state cannot be same as previous state.»
- **Una riga retrodatata deve trovare posto tra le sue vicine.** Anche inserire una riga della cronologia viene rifiutato quando la riga che la segue ha lo stesso stato, o uno che nell'ordine viene prima. Uno stato già finito quando lo aggiungete fa parte solo dello storico: i proprietari e gli iscritti alla pagina di stato non ne vengono informati, e il feed e i canali dicono che è stato aggiunto allo storico e da quando a quando è durato.
- **I pulsanti dell'intestazione seguono la posizione degli stati contrassegnati nell'ordine.** **Riconosci** e **Risolvi** vengono offerti in base a dove si trova lo stato attuale nell'elenco ordinato. Uno stato personalizzato posto *dopo* lo stato risolto non mostra mai un pulsante **Risolvi**, perché un incidente in esso conta già come risolto. Il menu degli stati nell'intestazione e il modulo di cambio di stato in Slack e Microsoft Teams offrono solo gli stati successivi a quello attuale; per un record nell'ultimo stato dell'elenco, Slack e Teams dicono «There is no later state to move this incident to.» invece di aprire un modulo vuoto.

Quindi, quando aggiungete uno stato, mettetelo dove un incidente ci passerebbe davvero. Ordinarlo male non ha solo un aspetto strano: rende impossibili delle transizioni. Spostare uno stato più in basso cambia il modo in cui contano gli incidenti che vi si trovano già, nel momento in cui lo rilasciate.

Un episodio sposta i suoi incidenti solo dove possono andare. Quando un episodio cambia stato, ciascuno dei suoi incidenti viene spostato con esso solo se l'ordine proprio dell'incidente consente il passaggio: un incidente che è già in quello stato, o oltre — risolto per conto suo, o in uno stato vostro posto dopo lo stato risolto — resta dov'è. Lo spostamento di ogni incidente resta nella sua cronologia e nel suo feed. In Slack e Microsoft Teams, il cambio di stato dell'episodio stesso dice quanti dei suoi incidenti si sono spostati con lui: un messaggio, non uno per incidente. Un incidente con un canale tutto suo viene informato del suo spostamento anche lì, come quando si sposta da solo. Un canale in cui pubblicano le vostre regole degli incidenti e che non viene informato dell'episodio viene informato una volta degli incidenti che ha spostato, in un solo messaggio che li nomina.

Un solo passaggio risale l'elenco: la riapertura da parte di una regola di raggruppamento. Una regola impostata per riaprire gli episodi risolti di recente riapre un episodio risolto quando arriva un incidente corrispondente entro la sua finestra, e riporta l'episodio al vostro stato di creazione. È un passaggio che fa OneUptime stesso — nulla di ciò che inviate può richiederlo — e non riapre gli incidenti dell'episodio.

Per correggere uno stato impostato per errore, eliminate la sua riga nella pagina della cronologia degli stati del record (vedete [La cronologia degli stati](#la-cronologia-degli-stati)). Il record torna allo stato della sua ultima riga rimasta; un episodio di cui eliminate la riga di risoluzione torna aperto, e il suo orario di risoluzione viene cancellato. Se a quel punto il record non è più riconosciuto, OneUptime riprende da dove si era fermato: ogni policy di reperibilità avvisa il suo livello successivo, e le persone le cui regole hanno ancora qualcosa da inviare lo ricevono.

Tramite l'API e Terraform l'ordine è la colonna `order`: i numeri più bassi vengono prima. Uno stato creato senza ordine va appena sopra lo stato risolto. Un numero che scrivete viene mantenuto come scritto e non sposta nessun altro stato, così uno stato gestito con Terraform rilegge il numero che gli è stato dato; di due stati con lo stesso numero si mostra prima il più vecchio. Gli stati predefiniti mantengono comunque il loro ordine: una scrittura che metterebbe due di essi allo stesso numero, o fuori ordine, viene rifiutata.

## Le gravità predefinite

Con il progetto vengono create tre gravità, in quest'ordine, dalla più grave:

| Gravità               | `order` | Colore    | Descrizione predefinita                                                                                                                                                                   |
| --------------------- | ------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Incidente critico** | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.                                                          |
| **Incidente grave**    | `2`     | `#fd625e` | Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing. |
| **Incidente minore**    | `3`     | `#ffbf53` | Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance. |

La gravità è obbligatoria quando dichiarate un incidente, ed è obbligatoria su ogni specifica di incidente nei criteri di un monitor, così ogni incidente — manuale o automatico — arriva con una gravità. Vedete [Dichiarare un incidente](/docs/incidents/declaring-incidents) per il flusso di dichiarazione e [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating) per il percorso guidato dai monitor.

## Modificare le gravità

Andate in **Incidenti → Impostazioni → Stati e gravità → Gravità incidente**. La stessa forma della pagina degli stati — una riga per gravità, dalla più grave, trascinate una riga per cambiarne il grado, **Crea: Gravità incidente** ne aggiunge una in fondo (la meno grave), con **Nome**, **Descrizione** e **Colore** nel modulo, e il colore già scelto come nel modulo degli stati.

Il grado conta ovunque OneUptime confronti le gravità: un episodio prende la gravità del suo incidente più grave, e i valori Critical e Warning di una raccomandazione di monitor corrispondono alla vostra prima e alla vostra seconda gravità.

Due differenze rispetto agli stati:

- **Nessuna è integrata.** Qualsiasi gravità può essere eliminata, comprese le tre predefinite, quando nessun incidente e nessun episodio la ha più: vedete [Archiviare uno stato o una gravità](#archiviare-uno-stato-o-una-gravità).
- **Non ci sono flag da ereditare, né «Conta come».** Una nuova gravità si comporta esattamente come quelle predefinite — è un'etichetta con un colore e un grado.

Dove la gravità fa più che descrivere: in **Incidenti → Regole → Regole di reperibilità**, il campo **Gravità degli incidenti** di una regola è un criterio di corrispondenza. Elencarvi **Incidente critico** è il modo in cui si esprime «avvisa il team del database per tutto ciò che è critico» — la policy di reperibilità vive sulla regola, non sulla gravità.

**Cambiare la gravità di un incidente** — con **Modifica** sulla scheda **Dettagli dell'incidente** dell'incidente, tramite l'API o Terraform (`incidentSeverityId`), con un flusso di lavoro o con gli strumenti di IA — fa le stesse quattro cose in qualunque modo venga inviata: il feed dell'incidente riceve una voce **Incident updated** che nomina la nuova gravità, le scadenze e lo stato dello SLA dell'incidente vengono ricalcolati, la sua regola di promemoria viene riabbinata, e le metriche degli incidenti contano un cambio di gravità. Salvare la gravità che l'incidente ha già non fa nulla di tutto ciò, quindi modificare solo il titolo di un incidente lascia le sue scadenze SLA, i suoi promemoria e il conteggio dei cambi di gravità come erano. La gravità di un avviso funziona allo stesso modo per la sua voce di feed e i suoi promemoria.

## Archiviare uno stato o una gravità

Archivia uno stato o una gravità che il tuo team non deve più usare, invece di eliminarlo. L'archiviazione non modifica alcun incidente. Eliminare uno stato toglie le sue righe dalla cronologia di ogni incidente, e una gravità non può essere eliminata finché ci sono incidenti che la hanno.

- **Archivia** si trova nel menu **⋯** della riga. Chiede prima conferma ed elenca le regole, i modelli, le misurazioni, i criteri dei monitor e i flussi di lavoro configurati per usare il valore: continuano a usarlo finché non li modifichi.
- **Le regole di reperibilità di ciascuno restano.** Per una gravità, la finestra di dialogo dice anche quante persone hanno regole di reperibilità per essa. Quelle regole restano come sono, quindi gli incidenti che ce l'hanno continuano a contattare quelle persone. Nella pagina **Come contattarmi** di ciascuno, la gravità archiviata compare per ultima, contrassegnata come **Archiviato**: le sue regole si possono modificare o rimuovere, ma non se ne possono aggiungere di nuove.
- **Nessuno può più sceglierlo.** Il modulo di dichiarazione, **Cambia stato**, l'intestazione dell'incidente, Slack, Microsoft Teams, le regole, i modelli e i criteri dei monitor lo escludono. L'API, Terraform e MCP lo rifiutano, indicando il valore e dove annullarne l'archiviazione.
- **Gli incidenti lo mantengono.** Un incidente che lo ha lo mantiene a ogni modifica successiva, la sua cronologia degli stati lo mostra ancora e puoi ancora filtrare in base a esso.
- **I valori archiviati sono elencati a parte**, nella sezione compressa **Stati incidente archiviati** o **Gravità incidente archiviate** sotto la tabella, con chi ha archiviato ciascuno e quando. **Annulla archiviazione** ne ripristina uno com'era.
- **Alcuni non possono essere archiviati.** Gli stati creato, confermato e risolto, e l'ultima gravità non archiviata del progetto. Il loro **Archivia** è bloccato, con il motivo.

**Elimina** dice prima cosa farebbe. Finché incidenti o episodi hanno il valore, l'eliminazione viene rifiutata e la finestra di dialogo li elenca. Altrimenti elenca cosa cambierebbe l'eliminazione e offre **Archivia invece**. Per eliminarne più di uno alla volta, selezionali e scegli **Elimina** in **Azioni di massa**: la finestra di dialogo dice prima la stessa cosa per tutti, quelli che non si possono eliminare restano come sono e gli altri vengono eliminati.

## Far passare un incidente da uno stato all'altro

Un incidente cambia stato in cinque modi:

| Modo                           | Dove                                                                                        | Che cosa chiede                                                                                                                                                                                              |
| ------------------------------ | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Pulsanti dell'intestazione** | L'intestazione dell'incidente: **Riconosci**, **Segna come `<state name>`** e **Risolvi**, e **Cambia stato in** sotto la freccia del pulsante principale | Una breve conferma — **Riconosci incidente** o **Risolvi incidente** — con **Notifica gli iscritti alla pagina di stato** e, ripiegata sotto **Aggiungi una nota pubblica**, la **Nota pubblica** facoltativa e il suo selettore **Seleziona modello di nota** (quando il progetto ha modelli di note). Una risoluzione comprime anche una causa principale facoltativa sotto **Aggiungi la causa principale**. |
| **Cronologia stato**           | **Cronologia stato** nel menu laterale dell'incidente                                       | Una riga aggiunta a mano, con **Stato dell'incidente**, **Inizia il** e **Notifica gli iscritti alla pagina di stato**.                                                                                     |
| **Riga dell'elenco** | Il menu **⋯** sulla riga di un incidente nell'elenco degli incidenti: **Riconosci**, **Risolvi** e **Cambia stato** | La conferma dell'intestazione, con il nome dell'incidente. Un incidente che un'altra modifica ha già spostato resta com'è, e la finestra dice perché. Non chiede la causa principale. |
| **Modifica di massa**          | **Riconosci**, **Risolvi** o **Cambia stato** su una selezione nell'elenco degli incidenti                               | Una pagina con lo stato, **Notifica gli iscritti alla pagina di stato** e lo stesso **Aggiungi una nota pubblica** ripiegato.                                                                               |
| **Automaticamente**            | Un criterio di monitor, o il vostro codice                                                  | Un criterio con **Risoluzione automatica dell'incidente** attiva risolve il suo incidente quando il criterio non è più soddisfatto. L'API cambia lo stato creando una riga in `/api/incident-state-timeline`. |

Se lo stato attuale viene prima dello stato riconosciuto, l'intestazione offre **Riconosci** e **Risolvi**. Dopo, il pulsante principale è lo stato successivo nel vostro ordine, con **Risolvi** accanto, oppure solo **Risolvi** quando nessun altro stato viene prima. Il riconoscimento ferma anche qualsiasi inoltro di reperibilità dell'incidente. Chi, con il proprio ruolo, non può cambiare lo stato dell'incidente vede i pulsanti bloccati e nessun menu degli altri stati: puntandone uno, compaiono le autorizzazioni che glielo permetterebbero.

Ognuno di questi modi scrive una riga della cronologia. Un cambio di stato fa anche alcune cose che non dovete chiedere: pubblica una voce nel feed dell'incidente, assegna un Comandante dell'incidente se l'incidente non ne ha ancora uno, e aggiorna l'orologio dello SLA. Riaprire un incidente risolto avvia un nuovo record SLA dall'ora di riapertura.

## Che cosa fa il riconoscimento

Un incidente è riconosciuto dal momento in cui passa nel vostro stato riconosciuto, in qualsiasi stato successivo — uno stato **Mitigated** o **Investigating** che avete messo sotto **Riconosciuto** — o in uno stato risolto, in qualunque dei cinque modi sopra venga spostato. La colonna **Conta come** della pagina delle impostazioni degli stati mostra quali sono questi stati. Una volta riconosciuto:

- **Riconosci non viene più offerto.** Né nell'intestazione dell'incidente, né nell'app mobile (il suo pulsante e il suo scorrimento), né in Slack o Microsoft Teams, né tramite `acknowledge_incident` del server MCP di OneUptime. Riconoscerlo comunque — da un avviso di reperibilità, da Slack o da Teams — non lo riporta indietro nel suo elenco: la risposta dice chi è arrivato prima e quando, come «Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM.»
- **La reperibilità smette di avvisare per lui.** Un responder che riconosce il proprio avviso dopo che un collega ha riconosciuto l'incidente, o l'ha fatto avanzare, vede il proprio avviso riconosciuto e l'incidente resta dov'è.
- **Lo SLA viene segnato come con risposta**, al primo spostamento di questo tipo; avanzare poi attraverso stati successivi mantiene quell'ora.
- **Il tempo di riconoscimento corre fino a quel primo spostamento** — il riquadro statistico della **Panoramica** dell'incidente, la metrica **Time to Acknowledge**, una misurazione che termina quando **L'incidente viene riconosciuto**, e l'MTTA nei riepiloghi di Slack e Microsoft Teams. Un incidente passato direttamente da **Identificato** a **Investigating** è stato riconosciuto allora; uno risolto subito è stato riconosciuto al momento della risoluzione.
- **Un filtro Riconosciuto** — sul widget dell'elenco degli incidenti di una dashboard, ad esempio — mostra gli incidenti nel vostro stato riconosciuto e in qualsiasi stato successivo, prima della risoluzione.
- **L'elenco degli incidenti dice chi lo ha riconosciuto**, nella colonna **Riconosciuto da** o, dove l'elenco non ha spazio per essa, sotto lo stato dell'incidente: chi ha fatto quel primo spostamento, dalla dashboard, dall'app mobile, da un avviso di reperibilità, da Slack o da Microsoft Teams. Una chiave API, un flusso di lavoro o OneUptime stesso sono indicati come tali. Un incidente risolto prima che qualcuno lo riconoscesse indica la persona che lo ha risolto, o nessuno se non è stata una persona, e uno di nuovo aperto non indica nessuno. Il filtro **Riconosciuto da** sopra l'elenco trova gli incidenti riconosciuti da una persona.

Avvisi ed episodi seguono la stessa regola, con i vostri stati degli avvisi.

## Che cosa fa la risoluzione

Un incidente viene risolto quando passa da uno stato sopra il vostro stato risolto allo stato risolto, o a qualsiasi stato successivo — in qualunque dei cinque modi sopra venga spostato. Ogni risoluzione:

- **Restituisce i monitor che l'incidente trattiene.** Un incidente dichiarato aperto trattiene i suoi monitor: li ha messi nel suo stato **Cambia lo stato del monitor in**, quando ne nomina uno, e, se dichiarato a mano con **Metti in pausa il monitoraggio** spuntato, ne ha sospeso il monitoraggio, tranne sui monitor impostati per continuare il monitoraggio durante gli incidenti. Una modifica mentre è aperto — aggiungere monitor, o cambiare quello stato — gli fa trattenere anche quelli. La risoluzione riprende il loro monitoraggio e li riporta a operativi, a meno che un altro incidente aperto li riguardi ancora, e da quel momento l'incidente non trattiene più nulla. Un monitor che un altro incidente aperto dichiarato a mano mette ancora in pausa resta in pausa; un incidente riaperto dopo la sua risoluzione non trattiene nulla, quindi non tiene nulla in pausa. Quindi un incidente dichiarato già risolto non restituisce nulla, e nemmeno una seconda risoluzione dopo una riapertura: uno stato che i suoi monitor hanno ricevuto nel frattempo — dalle loro sonde, da una manutenzione o impostato a mano — resta. Vedete [Monitoraggio mentre un incidente è aperto](/docs/incidents/declaring-incidents#monitoraggio-mentre-un-incidente-è-aperto).
- **Segna lo SLA come risolto** e, quando le bozze di post-mortem di OneUptime AI sono attive, stende un post-mortem.

Passare da **Risolto** a uno stato successivo — **Closed**, ad esempio — non è una seconda risoluzione: nulla di tutto ciò viene eseguito di nuovo, e non parte alcuno SLA nuovo. Un incidente dichiarato prima che OneUptime iniziasse a registrare questo restituisce i suoi monitor alla prossima risoluzione, come prima.

## Scrivere la causa principale mentre si risolve

Quando l'intestazione dell'incidente lo risolve, con **Risolvi** o con **Cambia stato in** uno stato risolto, la conferma comprime una **Causa principale** facoltativa sotto **Aggiungi la causa principale**: perché è successo. Ciò che scrivi lì diventa la causa principale dell'incidente, come se l'avessi scritto nella sua pagina **Causa principale**, e l'indagine di OneUptime AI sull'incidente viene valutata rispetto a esso (vedi [Come se la cava OneUptime AI](/docs/ai/ai-sre#come-se-la-cava-oneuptime-ai)). Se lo lasci vuoto, l'incidente viene risolto come prima e mantiene la causa principale che ha.

Scriverla richiede il permesso di modificare l'incidente, oltre a quello di cambiarne lo stato: a chi non ce l'ha **Aggiungi la causa principale** non viene offerto, e un cambio di stato che invia con una causa principale viene rifiutato per intero, così l'incidente mantiene il suo stato. Tramite l'API, inviala con la riga che crei in `/api/incident-state-timeline`, come `writtenRootCause` in `miscDataProps`.

## La cronologia degli stati

La pagina **Cronologia stato** nel menu laterale dell'incidente è la traccia di audit di ogni stato in cui è stato l'incidente. La scheda di quella pagina disegna l'intera vita dell'incidente come una cronologia:

- **La banda** mostra ogni stato come un tratto del suo colore, lungo quanto l'incidente vi è rimasto, così l'andamento dell'incidente si legge a colpo d'occhio. Finché l'incidente è aperto, la banda arriva fino a **Ora**; una volta risolto, termina poco dopo il suo ultimo cambio. Puntate un tratto per vedere quando è iniziato e quanto è durato, e fateci clic per trovarne il cambio nell'elenco. I cambi troppo vicini per distinguerli sono disegnati come un unico tratto a righe: fateci clic, o trascinate sulla banda, per ingrandire, e **Reimposta lo zoom** torna indietro.
- **Sopra la banda**, ogni stato è elencato con il tempo che l'incidente vi ha trascorso.
- **Sotto la banda**, ogni cambio è elencato dal più recente, raggruppato per giorno e nel vostro fuso orario: quando è iniziato e finito, quanto è durato, chi l'ha fatto e, sotto, **Iscritti alla pagina di stato:** se la notifica della pagina di stato per quel cambio è stata inviata, saltata o è ancora in attesa, con un link **maggiori dettagli** e — quando l'invio è fallito — un'azione **Riprova**. **Riprova** invia il cambio di stato solo agli iscritti che non l'hanno ancora ricevuto, a meno che tu non chieda di inviarlo di nuovo a tutti gli iscritti.

Ogni cambio ha due azioni:

- **Visualizza causa** — apre una finestra **Causa principale** che mostra il Markdown registrato con quel cambio di stato.
- **Visualizza log** — apre una finestra che spiega perché lo stato è cambiato, con un visualizzatore **Log dello stato dell'incidente**. Quando il cambiamento ha più di 90 giorni, il visualizzatore mostra solo il riepilogo del controllo che lo ha provocato, a meno che un server self-hosted non conservi i controlli completi più a lungo: vedete [Conservazione dei dati](/docs/telemetry/data-retention).

**Cronologia** e **Tabella**, nell'intestazione della scheda, passano dalla cronologia alla tabella che era prima la pagina e viceversa: una riga per cambio con **Inizia il**, **Termina il** e **Durata**, filtri, viste salvate e azioni di massa. La scelta resta salvata nel vostro browser, per ogni cronologia di stato. Avvisi, episodi ed eventi di manutenzione disegnano le loro cronologie di stato allo stesso modo. La **Cronologia di stato** di un monitor e di un sito di rete si apre invece sull'ultimo mese, scelto come qualsiasi altro intervallo di tempo, con il periodo precedente e quello successivo a un clic.

Nella dashboard, le righe della cronologia possono essere aggiunte ed eliminate, ma non modificate; un incidente mantiene sempre almeno una riga. Tramite l'API, lo `startsAt` di una riga può essere corretto, e ogni misurazione calcolata dalla cronologia lo segue. La riga precedente finisce allora al nuovo orario, che deve trovarsi tra gli inizi delle righe precedente e successiva. Anche lo stato di una riga può essere corretto, con uno che stia tra quelli delle righe precedente e successiva. L'ultima riga mantiene il suo stato, perché l'incidente si trova in quello: eliminate invece quella riga.

> [!WARNING]
> Eliminare la riga sbagliata riscrive la storia dell'incidente, quindi trattatelo come uno strumento di correzione e non come un'abitudine di pulizia.

## L'elenco Incidenti attivi

**Incidenti → Incidenti attivi** è l'elenco che tenete d'occhio durante un turno. La sua definizione è esattamente una condizione: lo stato attuale dell'incidente si trova sopra il vostro stato risolto — il primo stato nell'ordine contrassegnato con `isResolvedState`. Non si considera nient'altro — né la gravità, né l'età, né se qualcuno l'ha riconosciuto.

La voce del menu laterale porta un badge rosso con un contatore che usa la stessa query, così il badge e l'elenco coincidono sempre. Quando non c'è niente da vedere, la pagina lo dice.

La conseguenza pratica: uno stato personalizzato che aggiungete sopra lo stato risolto mantiene gli incidenti in questo elenco — «Mitigated» non significa «finito» — e uno che mettete dopo li toglie, come fa lo stato risolto. Avvisi ed episodi seguono la stessa regola con i propri stati, e i contatori del menu laterale, i promemoria, le pagine di stato e l'app mobile la leggono tutti.

**Tutti i progetti**, in cima a questo elenco quando fate parte di più di un progetto, lo apre per tutti i progetti di cui fate parte in una volta, con il progetto di ogni incidente accanto. Anche la campanella delle notifiche e **Incidenti attivi** nella palette dei comandi lo aprono. Gli incidenti di ogni progetto seguono gli stati di quel progetto, ogni incidente si apre nel proprio progetto e vedete ciò che potreste vedere in quel progetto: niente da un progetto in cui il vostro ruolo non può leggere gli incidenti, o che richiede il single sign-on finché non accedete con esso, e un incidente privato solo se appartiene a voi o a uno dei vostri team. **Non riconosciuto** restringe l'elenco agli incidenti ancora nello stato di creazione del loro progetto. **In attesa di te** e **In attesa di altri** li separano in base a chi deve occuparsene, come fa la campanella: vedete [Che cosa conta la campanella](/docs/introduction/home#che-cosa-conta-la-campanella).

## Informare gli iscritti alla pagina di stato di un cambio di stato

Un cambio di stato può avvisare gli iscritti alla vostra pagina di stato, ma passa attraverso diversi controlli. Capirli risparmia parecchie indagini del tipo «perché nessuno è stato avvisato».

```mermaid title="Un cambio di stato raggiunge gli iscritti?"
flowchart TB
    change["Cambio di<br/>stato salvato"] --> box{"Casella<br/>Notifica attiva?"}
    box -->|No| skipped["Saltato"]
    box -->|Sì| note{"Con una nota<br/>pubblica?"}
    note -->|Sì| carried["La nota è<br/>il messaggio"]
    note -->|No| queued["Riga in coda"]
    queued --> gates{"Supera ogni<br/>controllo?"}
    gates -->|No| reason["Saltato, motivo<br/>registrato"]
    gates -->|Sì| sent["Iscritti avvisati"]
```

La notifica viene richiesta per ogni riga della cronologia da **Notifica gli iscritti alla pagina di stato** (`shouldStatusPageSubscribersBeNotified`), la casella di controllo della finestra di cambio di stato e del modulo manuale della cronologia. Nella finestra di cambio di stato parte disattivata quando l'incidente è stato dichiarato senza avvisare gli iscritti. La stessa casella decide anche se la nota pubblica della finestra avvisa qualcuno. Quando è disattivata, la riga viene salvata con uno stato saltato e una spiegazione. Quando è attiva, la riga viene messa in coda e un'attività in background la prende in carico — l'attività gira ogni minuto, quindi la consegna è rapida ma non istantanea.

**La riga in coda viene poi saltata quando vale una qualsiasi di queste condizioni:**

- **Il nuovo stato è lo stato di creazione.** Gli iscritti sono già stati informati quando l'incidente è stato dichiarato, quindi la prima riga della cronologia volutamente non invia un secondo messaggio.
- **Lo stato era già finito quando è stato aggiunto.** Una riga retrodatata seguita da una più recente corregge solo lo storico: l'incidente è in un altro stato.
- **L'incidente non ha monitor collegati.** Senza risorse, non c'è alcuna pagina di stato su cui collocare l'incidente.
- **L'incidente non è visibile sulla pagina di stato** (`isVisibleOnStatusPage` è disattivato).
- **La pagina di stato ha gli incidenti disattivati** (`showIncidentsOnStatusPage` è disattivato). Questo vale per singola pagina di stato — le altre pagine che mostrano lo stesso monitor vengono comunque avvisate.
- **La pagina di stato è fuori dall'ambito dell'incidente.** Un incidente limitato ad alcune pagine di stato con **Limita a queste pagine di stato** avvisa solo quelle pagine tra quelle che elencano i suoi monitor, e una pagina con **Mostra solo gli incidenti limitati a questa pagina** attivo non viene mai avvisata di un incidente che non è limitato a essa. Anche questo vale per singola pagina di stato. Vedete [Una pagina di stato per pubblico](/docs/status-pages/one-status-page-per-audience).

**Un'altra cosa che cambia l'esito.** Se scrivete una **Nota pubblica** nella finestra di cambio di stato (sotto **Aggiungi una nota pubblica**) o nell'azione di massa **Cambia stato** mentre **Notifica gli iscritti alla pagina di stato** è attiva, la riga della cronologia viene segnata come già notificata invece di essere messa in coda, e il suo messaggio di stato dice che l'ha portata la nota. È la nota stessa a raggiungere gli iscritti, così ricevono un messaggio invece di due. Una nota che contiene solo spazi non viene pubblicata, e la riga viene messa in coda come di consueto. I cambi di stato della manutenzione programmata funzionano allo stesso modo. Il tipo di evento dietro il semplice messaggio di cambio di stato è `Subscriber Incident State Changed`.

**La nota dice in che stato è ora l'incidente.** Poiché la nota è l'unico messaggio, nomina il nuovo stato su ogni canale, come avrebbe fatto il messaggio di cambio di stato: l'oggetto dell'e-mail è `[Resolved Incident] <title>` e i suoi dettagli mostrano una riga **Stato** nel colore dello stato, l'SMS dice `Incident <title> on <status page> is Resolved.`, i messaggi Slack e Microsoft Teams portano una riga `**Status:** Resolved`, e il payload `IncidentNoteCreated` del webhook porta `incidentState` in `data`. Una nota pubblicata da sola mantiene il suo messaggio consueto, così come la notifica di aggiornamento di una modifica.

**Pubblicare la nota richiede un permesso a sé.** Cambiare lo stato e pubblicare una nota pubblica sono permessi distinti (**Create Incident State Timeline** e **Create Incident Status Page Note** in un ruolo personalizzato; i ruoli integrati di incidente e di progetto li hanno entrambi). Cambiare lo stato non richiede il permesso di modificare l'incidente: vedete [Cambiare uno stato](/docs/permissions/index#cambiare-uno-stato). A chi può cambiare lo stato di un incidente ma non pubblicare note pubbliche non viene offerto **Aggiungi una nota pubblica** nella finestra né nell'azione di massa **Cambia stato**. Un cambio di stato che invia con una nota tramite l'API viene rifiutato per intero, con un messaggio che dice che lo stato non è stato cambiato e perché, così un cambiamento non viene mai registrato come comunicato da una nota che non è mai stata pubblicata. Senza la nota, il cambiamento passa. Avvisi, episodi di avvisi ed episodi di incidenti offrono invece una nota privata con un cambio di stato (**Aggiungi una nota privata**), e funziona allo stesso modo: pubblicarla richiede il permesso proprio della nota (**Create Alert Internal Note**, **Create Alert Episode Internal Note** o **Create Incident Episode Internal Note** in un ruolo personalizzato; i ruoli integrati di avviso, di incidente e di progetto li hanno), e un cambio di stato inviato con una nota privata da qualcuno che non ce l'ha viene rifiutato per intero, quindi lo stato non cambia.

**Il cambio di stato di un incidente privato porta una nota privata.** Un incidente privato non accetta note pubbliche, quindi la sua finestra di cambio di stato raccoglie **Aggiungi una nota privata** al posto di **Aggiungi una nota pubblica**, non chiede nulla sugli iscritti e offre la nota a chi può pubblicare una nota privata su di esso. L'azione di massa **Cambia stato** aggiunge la sua nota come nota privata a ogni incidente privato che sposta e non avvisa nessuno al riguardo. Un cambio di stato inviato tramite l'API con una nota pubblica su un incidente privato viene rifiutato per intero: «The state was not changed: it comes with a public note, and this incident is private, so public notes cannot be added to it. Post the note as a private note, or leave it out.»

**Inviato significa inviato a ogni iscritto.** L'attività attende ogni messaggio e lo conta come inviato o non riuscito, per pagina di stato e canale, e il messaggio di stato della riga elenca questi conteggi. Un solo messaggio non riuscito, o un invio scaduto o interrotto, rende la riga **Non riuscito**. Vedete [Iscritti e annunci](/docs/status-pages/subscribers#verificare-che-cosa-è-stato-inviato).

Per sapere chi riceve questi messaggi e come vengono scelti i modelli, vedete [Iscritti e annunci](/docs/status-pages/subscribers).

## Tenere un incidente fuori dalla pagina di stato

Quattro cose distinte decidono se un incidente compare su una pagina pubblica, e tutte e quattro devono essere vere:

- **Mostra incidenti** (`showIncidentsOnStatusPage`) sulla pagina di stato stessa.
- **Visibile sulla pagina di stato** (`isVisibleOnStatusPage`) sull'incidente — un interruttore della pagina **Impostazioni** dell'incidente. Vale true per impostazione predefinita e non si trova nella procedura guidata di dichiarazione; un criterio di monitor può impostarlo con **Mostra incidente sulla pagina di stato**. Un incidente dichiarato nascosto non avvisa alcun iscritto quando viene creato; quando in seguito attivate questo interruttore, il modulo di modifica offre **Notifica agli iscritti che questo incidente è stato creato**. Vedete [Dichiarare un incidente](/docs/incidents/declaring-incidents).
- **La pagina è alla portata dell'incidente.** La pagina elenca uno dei monitor dell'incidente e, se l'incidente è limitato ad alcune pagine di stato, è una di queste. Una pagina con **Mostra solo gli incidenti limitati a questa pagina** attivo mostra solo gli incidenti limitati a essa. Vedete [Una pagina di stato per pubblico](/docs/status-pages/one-status-page-per-audience).
- **Lo stato attuale si trova sopra lo stato risolto.** È questo che toglie un incidente dalla sezione attiva: la query della pagina di stato recupera gli incidenti il cui stato attuale è sopra il vostro stato risolto, quindi lo stato risolto e qualsiasi stato successivo tolgono l'incidente. Non archiviate né chiudete nulla — lo risolvete, e passa nello storico.

**Gli incidenti privati non compaiono mai.** Attivare **Incidente privato** nasconde l'incidente da ogni pagina di stato, indipendentemente dagli interruttori qui sopra, e lo riserva ai suoi proprietari più gli Amministratori del progetto e i Proprietari del progetto. Nulla di esso raggiunge nemmeno un iscritto alla pagina di stato: né la sua creazione, né i suoi cambi di stato, né le sue note pubbliche, né il suo post-mortem. Le immagini della sua descrizione, del suo post-mortem, dei suoi campi personalizzati e delle sue note pubbliche non sono visibili a tutti finché è privato. Non accetta nemmeno note pubbliche: vedi [Gli incidenti privati accettano solo note private](/docs/incidents/notes-owners-and-feed#gli-incidenti-privati-accettano-solo-note-private).

I due interruttori vengono tenuti allineati, così la pagina **Impostazioni** dell'incidente mostra sempre ciò che fanno le pagine di stato:

- Rendere privato un incidente disattiva insieme **Visibile sulla pagina di stato**.
- Attivare **Visibile sulla pagina di stato** mentre l'incidente resta privato lo lascia disattivato. Per pubblicare un incidente privato, disattivate **Incidente privato** e attivate **Visibile sulla pagina di stato** — in un unico salvataggio, o uno dopo l'altro.

Questo vale in qualunque modo venga scritto l'incidente: la dashboard, l'API, Terraform, un flusso di lavoro, un monitor, un modello di incidente o una regola di privacy. Un valore inviato come testo, come `"true"`, conta quanto `true`. Una scrittura su molti incidenti che attiva **Visibile sulla pagina di stato** — l'**Update Many** di un flusso di lavoro, ad esempio — mostra quelli che non sono privati e lascia nascosto ogni incidente privato. Ogni incidente viene deciso così com'è quando la scrittura lo raggiunge, così un cambiamento della sua privacy che arriva nello stesso momento non viene mai sovrascritto: un incidente non viene mai salvato privato e visibile insieme. Un incidente creato privato viene creato nascosto, e non avvisa alcun iscritto della sua creazione.

**Gli episodi seguono la stessa regola.** Un episodio di incidente privato è nascosto da ogni pagina di stato, qualunque cosa dica il suo interruttore **Visibile sulla pagina di stato**, e i suoi iscritti non vengono informati di nulla. Nella pagina **Impostazioni** dell'episodio, l'interruttore lo dice, e resta disattivato finché l'episodio è privato. Un incidente privato non porta mai il suo episodio su una pagina di stato: un episodio raggiunge una pagina solo attraverso incidenti che non sono privati.

:::details Aggiornare da una versione senza queste regole
Gli incidenti e gli episodi salvati come privati con **Visibile sulla pagina di stato** ancora attivo, da prima di queste regole, se lo vedono disattivare all'aggiornamento. Non viene inviato nulla a nessuno. Le immagini che un incidente o episodio del genere aveva reso visibili a tutti tornano private, a meno che qualcosa che mostrano le vostre pagine di stato le contenga ancora. Lo stesso vale per le immagini nelle note pubbliche di incidenti, episodi ed eventi di manutenzione che le vostre pagine di stato non mostrano, che prima restavano visibili a tutti.
:::

Quanto storico risolto conserva la pagina è un'impostazione della pagina di stato, non dell'incidente. Vedete [Risorse e gruppi della pagina di stato](/docs/status-pages/resources-and-groups) per come i monitor della pagina decidono quali incidenti compaiono.

## Passaggi successivi

:::cards
- [Dichiarare un incidente](/docs/incidents/declaring-incidents): Scegliete uno stato di partenza e una gravità quando dichiarate.
- [Note, proprietari e feed degli incidenti](/docs/incidents/notes-owners-and-feed): Pubblicate la nota pubblica che accompagna un cambio di stato.
- [Impostazioni e automazione degli incidenti](/docs/incidents/settings): Misurate il tempo tra gli stati, e usate le gravità nelle regole.
- [Iscritti e annunci](/docs/status-pages/subscribers): Chi riceve i messaggi che invia un cambio di stato.
:::
