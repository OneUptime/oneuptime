# Widget della dashboard

Un widget è un riquadro di una dashboard. Questa pagina elenca ogni widget del catalogo **Aggiungi widget**, che cosa mostra e le impostazioni che contano, negli stessi gruppi del catalogo. Per posizionare i widget sulla griglia e salvarli, vedi [Creare una dashboard](/docs/dashboards/authoring).

:::cards
- [Quale widget usare?](#quale-widget-usare): Scegli in base alla domanda a cui risponde il riquadro.
- [Grafici e numeri](#grafici-e-numeri): Grafico, Valore, Indicatore e Tabella, da una query di metriche.
- [Log, tracce e sicurezza](#log-tracce-e-sicurezza): Grafici dei volumi, flussi in tempo reale ed elenchi.
- [Ordinare elenchi e tabelle](#ordinare-elenchi-e-tabelle): Ordina per una colonna e scegli l'ordine che vedono tutti.
- [Quando un widget non può essere mostrato](#quando-un-widget-non-può-essere-mostrato): Che cosa mostra un widget rotto, e come sistemarlo.
:::

## Quale widget usare?

Parti dalla domanda a cui deve rispondere il riquadro:

| La domanda | Il widget |
| --- | --- |
| Come è cambiata una metrica nel tempo? | **Grafico** |
| Quanti log, di quale gravità, nel tempo? | **Grafico dei log** |
| Quanto sono veloci le richieste, e quante falliscono, nel tempo? | **Grafico delle tracce** |
| Qual è un certo numero in questo momento? | **Valore**, oppure **Indicatore** quando ha un intervallo noto |
| Quali host, servizi o endpoint si distinguono? | **Tabella** o **Tabella delle tracce** |
| Che cosa sta succedendo in questo momento? | **Flusso di log**, **Elenco delle tracce**, **Elenco incidenti** o **Elenco avvisi** |
| I nostri siti sono tutti attivi? | **Elenco monitor** |
| Stiamo mantenendo l'affidabilità che abbiamo promesso? | **SLO** o **Elenco SLO** |
| Le persone completano un percorso, e tornano? | **Funnel** o **Fidelizzazione degli utenti** |
| In che stato sono i nostri cluster e i nostri host? | Un widget del gruppo Infrastruttura |
| Dove si trova nel mondo la nostra rete, e che cosa è inattivo? | **Mappa di rete** |
| Quanto costano i nostri cloud, e quale team spende? | **Costo cloud** |
| Un titolo, una nota, l'ora in un altro ufficio? | **Testo** o **Orologio** |
| Dati conservati fuori da OneUptime? | Un widget del gruppo Fonti di dati esterne |
| Qualcosa che nessun widget copre? | **HTML**, una volta sicuro che nessun altro widget lo faccia |

```mermaid title="Scegliere un widget, una domanda alla volta"
flowchart TB
    q1("La risposta cambia<br/>nel tempo?") -->|"Sì"| w1["Grafico, Log Chart<br/>o Trace Chart"]
    q1 -->|"No"| q2("È un solo numero?")
    q2 -->|"No"| q3("Sono cose e<br/>il loro stato?")
    q2 -->|"Sì"| w2["Valore, o Indicatore<br/>se l'intervallo è noto"]
    q3 -->|"Sì"| w3["Un widget di elenco,<br/>o una tabella"]
    q3 -->|"No"| w4["Testo, Orologio<br/>o HTML"]
```

La maggior parte delle dashboard ne combina alcuni: un grafico in alto, uno o due valori accanto, un titolo di testo e uno o due elenchi sotto.

## Grafici e numeri

Questi quattro widget leggono una query di metriche, costruita come la costruisce l'esploratore delle metriche: scegli una metrica e un'aggregazione, aggiungi filtri sugli attributi, e raggruppa per un attributo per ottenere una serie per valore.

### Grafico

Una serie temporale di una o più query di metriche nell'intervallo di tempo della dashboard. **Tipo di grafico** la disegna come grafico a linee, a barre, ad aree, ad aree sovrapposte o a torta. **Aggiungi query** aggiunge un'altra query di metriche, e **Aggiungi formula** una formula per combinarle con `+`, `-`, `*`, `/`, `%`, `^` e parentesi, come in `(1 - a) * 100`. Le **Impostazioni di visualizzazione** di ogni query aggiungono una legenda e un'unità, un colore, linee di avviso e critiche, e una frequenza al secondo per i contatori che crescono soltanto.

Ogni query disegna un proprio grafico, uno sotto l'altro nel widget. Per disegnare invece una query sul grafico della query precedente, come altre linee sugli stessi assi, attiva **Sovrapponi alla query precedente** nelle sue **Impostazioni di visualizzazione**: per esempio `mem_used` e `mem_total` in un solo grafico. Ogni query dopo la prima ha questo interruttore, e ogni query che lo ha attivo si unisce allo stesso grafico, quindi tre o più query possono condividerne uno. Disattivalo per ridare alla query un grafico proprio.

Un grafico sovrapposto prende il titolo, il tipo di grafico e l'asse dei valori di sinistra dalla sua prima query, quindi una query al suo interno si legge nell'unità di quella query quando è possibile. Una query in un'altra unità dello stesso tipo viene disegnata nell'unità del grafico, come megabyte su un grafico in gigabyte, o secondi su un grafico in millisecondi. Una query in un'unità di un altro tipo, come byte su un grafico in percentuale, viene disegnata su un secondo asse dei valori a destra del grafico, nella sua unità, e l'interruttore lo indica. La legenda sotto il grafico nomina l'unità di ciascun asse e l'asse su cui è disegnata ciascuna serie. Solo un terzo tipo di unità non rientra in nessuno dei due assi: viene disegnata su una scala propria, senza asse, e sia il grafico sia l'interruttore lo indicano. Leggi i suoi valori nella legenda e nel tooltip, oppure dai a una query del genere un grafico proprio per leggerla su un asse.

Usalo quando è la forma della linea a raccontare la storia: latenza, errori, throughput o profondità di una coda.

### Valore

Un grande numero con uno sparkline: il valore della query sull'intero intervallo di tempo, sommato per una somma o un conteggio, il più alto per un massimo, il più basso per un minimo, e la media negli altri casi. Una freccia confronta la seconda metà dell'intervallo con la prima, ciascuna metà calcolata allo stesso modo, colorata in base a **Direzione dell'andamento**: se un valore più alto è meglio o peggio, oppure dedotto dal nome della metrica. Punta il cursore sulla freccia per vedere il valore di ciascuna metà, e sullo sparkline per leggere valore e ora di qualsiasi punto. **Soglia di avviso** rende lo sfondo giallo e **Soglia critica** rosso quando il valore li raggiunge. Nelle **Impostazioni di visualizzazione** della query, **Converti in tasso al secondo** lo trasforma in un tasso, come le richieste al secondo per un conteggio di richieste, e **Unità** imposta l'unità in cui è scritto.

Usalo quando un numero risponde alla domanda: il tasso di errori, la latenza P95 o le richieste servite oggi.

### Indicatore

Un quadrante tra un minimo e un massimo, 0 e 100 se non li imposti, con una zona gialla a partire da **Soglia di avviso** e una zona rossa a partire da **Soglia critica**.

Usalo quando il valore vive in un intervallo noto: l'uso di CPU o disco in percentuale, o la capacità di una coda.

### Tabella

Valori di metriche come righe. **Raggruppa per attributi** dà una riga per valore, per esempio una per `host.name`; senza, ogni riga è un intervallo di tempo. **Metriche e colonne** imposta le colonne: metriche, e formule su di esse, come la disponibilità in percentuale. Quando raggruppi, **Riduci nel tempo** trasforma la serie di ogni riga in un solo valore: l'ultimo valore, la media, la somma, il minimo o il massimo.

Attiva **Colora in base alle soglie** in una colonna per colorarne i valori: un valore che raggiunge la **Soglia di avviso** diventa ambra, con un triangolo, e uno che raggiunge la **Soglia critica** diventa rosso e in grassetto, con un cerchio. Una colonna in percentuale parte da 80 e 90. Per una colonna in cui il problema sono i valori bassi, come lo spazio libero su disco, scegli **Più basso è peggio** in **Direzione**.

Le soglie leggono il numero che la tabella mostra, quindi una metrica di utilizzo inviata come frazione di 1, come `system.cpu.utilization`, viene mostrata e confrontata come percentuale. In **Colori delle soglie**, **Sfondo colorato** riempie l'intera cella invece di colorare il numero.

Usala per una suddivisione invece che per un andamento: gli host più rumorosi, gli errori per servizio, le richieste per endpoint.

### Mappature dei valori

Un numero può dire che cosa significa. In **Mappature dei valori**, nelle impostazioni di un valore o della colonna di una tabella, indica come appaiono alcuni dei suoi valori: `DOWN` in rosso per 101, verde da 0 a 80, oppure `UNKNOWN` in grigio quando non arriva nulla. Ogni mappatura riguarda uno di questi tre casi:

- **Valore**: un numero o un testo, come 101 o `failed`.
- **Intervallo**: tutti i numeri da uno a un altro, entrambi compresi. Lascia vuoto un estremo se da quella parte non c'è un limite.
- **Nessun dato**: non c'è alcun valore.

Dalle un testo, un colore o entrambi. Con il solo colore il numero resta, in quel colore. Un testo prende il posto del numero, a meno che tu non attivi **Mostra il valore accanto al suo testo**. Come le soglie, le mappature leggono il numero che il widget mostra, e il colore di una mappatura prevale su quello di una soglia.

Se due corrispondono allo stesso valore, vale la prima dell'elenco; trascinale nell'ordine che vuoi. Con intervalli da 0 a 80 e da 80 a 95, una lettura di 80 è nel primo.

### Seguire un monitor

Un numero può sembrare normale mentre ciò che misura è fuori servizio. Scegli un monitor in **Stato del monitor**, nelle impostazioni di un valore o di un grafico, e il widget lo dice finché quel monitor non è operativo. Un valore mostra lo stato del monitor, come «Offline», nel colore dello stato, con il numero accanto. Un grafico mostra lo stato accanto al titolo e conserva le sue linee. Quando il monitor è di nuovo operativo, il widget torna da solo alla normalità al suo aggiornamento successivo.

Chi non può vedere il monitor vede il widget senza lo stato.

## Testo, orologio e HTML

Questi widget non hanno bisogno di una fonte di dati.

### Testo

Una riga o un blocco di testo, per un titolo, una nota o i link ai tuoi runbook. Attiva **Markdown** per disegnare titoli, link, elenchi, codice e tabelle; altrimenti il testo appare come l'hai scritto, in grassetto, corsivo o sottolineato se vuoi.

### Orologio

L'ora attuale in qualsiasi fuso orario, in cifre o con un quadrante analogico, con un'etichetta come "Ufficio di Sydney". Senza fuso orario, mostra quello di ciascun visualizzatore. Aggiungine uno per ufficio per vedere chi è sveglio.

### HTML

Il tuo HTML, CSS e JavaScript, disegnato come widget. Le sue impostazioni sono il corpo HTML, un foglio di stile facoltativo, uno script facoltativo e tre interruttori di autorizzazione.

Usalo quando ti serve qualcosa che nessun widget integrato copre: un badge di terze parti incorporato, una tabella presa da un'API interna, una legenda personalizzata o una serie di link con stile verso i tuoi strumenti.

#### Che cosa può e non può fare

Il widget viene reso in un frame isolato (sandbox) sulla propria origine isolata. Dentro quel frame il tuo codice può fare più o meno qualsiasi cosa: costruire il DOM, eseguire timer, fare richieste a qualsiasi URL, disegnare su un canvas.

Quello che non può fare è raggiungere la pagina di OneUptime che lo circonda. Non ha accesso al DOM della dashboard, ai cookie, allo storage locale né alla sessione dell'API, e non può far navigare altrove la scheda del browser. Questo vale sia che la dashboard sia privata sia che sia condivisa pubblicamente.

Due conseguenze da conoscere prima di incollare qualcosa:

- Un `fetch` dal widget è una richiesta cross-origin da un'origine opaca, quindi il server che chiami deve consentirla con CORS. Chiamare l'API di OneUptime da qui non è supportato.
- Il widget parte trasparente. Imposta uno sfondo su `body` nel tuo CSS se vuoi che riempia la scheda. Nel tema scuro il suo testo parte chiaro e il suo elemento `<html>` ha la classe `dark`: inizia una regola CSS con `html.dark` per dare uno stile solo al tema scuro.

#### Usare le variabili della dashboard

Scrivi `{{variableName}}` in qualsiasi punto dell'HTML, del CSS o del JavaScript e viene sostituito con il valore attuale di quella variabile prima che il widget venga reso. Scegliere un nuovo valore rende di nuovo il widget. Un segnaposto che nomina una variabile inesistente resta com'è.

Gli script ricevono gli stessi valori, più l'intervallo di tempo della dashboard, in `window.ONEUPTIME`:

```javascript title="window.ONEUPTIME"
window.ONEUPTIME.variables.environment; // current value, or "" if unset
window.ONEUPTIME.startDate; // ISO 8601 string, start of the dashboard's time range
window.ONEUPTIME.endDate; // ISO 8601 string, end of it
```

Il widget si ricarica ogni volta che la dashboard si aggiorna, quindi un widget che recupera i propri dati tiene il passo con l'intervallo di aggiornamento.

#### Autorizzazioni

**Esegui JavaScript** (attivo per impostazione predefinita) esegue il tuo script. Disattivalo per rendere solo markup e stili: lo script viene allora escluso del tutto dal widget, anziché essere semplicemente bloccato.

**Apri i link in una nuova scheda** (attivo per impostazione predefinita) permette ai link e a `window.open` di aprire una scheda del browser. I link si aprono sempre in una nuova scheda; il widget non può mai far navigare la dashboard stessa.

**Consenti l'invio dei moduli** (disattivato per impostazione predefinita) permette a un `<form>` dentro il widget di essere inviato.

Chi può modificare la dashboard decide che cosa esegue questo widget, e tutti quelli che visualizzano la dashboard lo eseguono: su una dashboard pubblica, questo include i visitatori anonimi. Tratta l'accesso in modifica a una dashboard con un widget HTML come tratteresti l'accesso a qualsiasi altro codice che rilasci.

## Log, tracce e sicurezza

| Widget | Che cosa mostra | Impostazioni che contano |
| --- | --- | --- |
| **Grafico dei log** | Il volume dei log nel tempo, una serie per gravità, come barre, linee o aree. | Gravità, testo contenuto nel corpo, filtri sugli attributi. |
| **Flusso di log** | Le ultime righe di log che corrispondono a un filtro. | Gravità, testo contenuto nel corpo, filtri sugli attributi come `@service.name:checkout`, quante righe. |
| **Grafico delle tracce** | Numero di richieste, numero di errori o tempo di risposta (medio, minimo, massimo, da P50 a P99) nel tempo. | La metrica, quali span contare, e un attributo per cui dividere le serie. |
| **Elenco delle tracce** | Le ultime tracce, con la loro durata e il loro stato. | Stato, quante righe. |
| **Tabella delle tracce** | I principali nomi di span, stati o valori di attributo per numero di richieste, con i tempi di risposta mediano, medio, minimo e massimo. | Per che cosa raggruppare le righe, e quali span contare. |
| **Eventi di sicurezza** | Gli ultimi eventi di sicurezza, con gravità, classe di evento e host. | Gravità, classi di evento, testo contenuto nel messaggio. |
| **Flusso degli eventi di sicurezza** | Un flusso di eventi di sicurezza dalla loro origine, attraverso la classe di evento, fino alla gravità. | Gravità, quanti eventi. |

I widget delle tracce contano solo gli span radice, come fa l'esploratore delle tracce, a meno che tu non includa gli span figli nelle loro impostazioni. Uno schema comune è un grafico della latenza in alto con un elenco di tracce lente sotto.

## Incidenti, avvisi e monitor

| Widget | Che cosa mostra | Filtri |
| --- | --- | --- |
| **Elenco incidenti** | Gli incidenti con il loro stato e la loro gravità. | Non risolti, riconosciuti o risolti; gravità, stato, monitor ed etichette. |
| **Elenco avvisi** | Gli avvisi con il loro stato e la loro gravità. | Non risolti, riconosciuti o risolti; gravità, stato, monitor ed etichette. |
| **Elenco monitor** | I monitor con il loro stato attuale. | Operativi o no, stato, tipo di monitor ed etichette, oppure una **Variabile etichetta** che i visualizzatori scelgono nella barra degli strumenti. |

Come la maggior parte dei widget di elenco, questi tre possono disegnare un alveare di celle colorate per stato al posto di una tabella: sceglilo in **Modalità di visualizzazione**. Mostrano lo stato attuale, qualunque sia l'intervallo di tempo della dashboard.

## Obiettivi del livello di servizio

### SLO

Un singolo obiettivo del livello di servizio, disegnato come un solo numero o come una linea nel tempo.

**Impostazioni**: quale SLO, oppure lo SLO scelto in una variabile della dashboard; quale dei suoi tre numeri (SLI, Error Budget Remaining o Burn Rate); la visualizzazione Tile o Grafico; e un titolo facoltativo.

- **Riquadro** mostra il numero attuale, più una seconda riga quando c'è: l'obiettivo sotto lo SLI, i minuti rimanenti sotto l'error budget. Un'etichetta di stato colora l'insieme.
- **Grafico** disegna lo stesso numero sull'intervallo di tempo della dashboard, con l'obiettivo segnato da una linea tratteggiata sulla serie dello SLI. Lo storico viene scritto ogni pochi minuti dal worker di valutazione, quindi uno SLO appena creato appare vuoto nel grafico finché non viene valutato per la prima volta.

Usalo quando la dashboard risponde a "stiamo rispettando ciò che abbiamo promesso?" piuttosto che a "che cosa sta succedendo adesso?".

Il widget SLO funziona sulle [dashboard pubbliche](/docs/dashboards/sharing). Ciò che viene pubblicato sono i numeri principali dello SLO (nome, obiettivo, SLI attuale, error budget rimanente, burn rate e stato), qualunque sia quello che il widget disegna. La sua definizione resta privata: i monitor che osserva, le sue etichette, la descrizione, la query e la pianificazione della valutazione non vengono mai inviati a un visitatore pubblico. Un widget Tile pubblica solo quei numeri attuali; un widget Grafico pubblica anche lo storico dell'unica serie che disegna, e nient'altro.

### SLO List

Ogni SLO con il suo stato, lo SLI, l'error budget e il burn rate, a partire da quello con meno budget rimasto. Filtralo per stato o etichette, oppure con una **Variabile etichetta** che i visualizzatori scelgono nella barra degli strumenti. [Metriche e dashboard degli SLO](/docs/slo/metrics) mostra entrambi i widget SLO all'opera.

## Analisi del prodotto

| Widget | Che cosa mostra |
| --- | --- |
| **Funnel** | Un funnel salvato nella pagina **Funnel** di un'applicazione RUM: delle persone che hanno fatto il suo primo passaggio nell'intervallo di tempo della dashboard, quante sono andate avanti a ogni passaggio successivo. |
| **Fidelizzazione degli utenti** | Una tabella di fidelizzazione salvata nella sua pagina **Fidelizzazione degli utenti**: le persone raggruppate in base a quando hanno fatto per la prima volta il suo evento iniziale, e la quota di ogni gruppo tornata in ogni periodo successivo, con **Tutte le coorti** sopra. |

Salva prima il funnel o la tabella di fidelizzazione nella sua pagina (vedi [Funnel e tabelle di fidelizzazione salvati](/docs/rum/product-analytics#funnel-e-tabelle-di-fidelizzazione-salvati)), poi sceglilo nelle impostazioni del widget. Il widget prende il suo nome come titolo, a meno che tu non gliene dia uno, e lo rilegge a ogni aggiornamento, così una modifica salvata nella pagina compare sulla dashboard. **Apri in Funnel** o **Apri in Fidelizzazione degli utenti** lo apre nella sua pagina, nell'intervallo di tempo della dashboard. Vederlo richiede ciò che richiede vedere la pagina. Una dashboard pubblica ne mostra solo il titolo: i suoi numeri contano gli utenti finali della tua applicazione. Un widget troppo stretto per tutti i periodi della sua tabella mostra i primi che ci stanno e indica sotto la tabella quanti altri ce ne sono; anche quella riga apre la tabella nella sua pagina.

## Infrastruttura

Ognuno di questi widget elenca le risorse che un agent o un collector comunica a OneUptime. Restringili per cluster, host o namespace nei loro filtri, e mostrali come elenco o come alveare.

| Gruppo | Widget | Alimentato da |
| --- | --- | --- |
| **Host** | **Host**, con il loro stato di connessione, sistema operativo, CPU e memoria | Il collector su ogni host: vedi [Cosa conta come host](/docs/telemetry/hosts#cosa-conta-come-host) |
| **Kubernetes** | **Pod**, **Nodi**, **Spazi dei nomi**, **Distribuzioni**, **StatefulSets**, **DaemonSets**, **Lavori**, **CronJobs** | L'[Agent Kubernetes](/docs/monitor/kubernetes-agent) |
| **Docker** | **Host**, **Contenitori**, **Immagini**, **Reti**, **Volumi** | L'agent Docker |
| **Docker Swarm** | **Nodi**, **Servizi** | L'agent Docker Swarm |
| **Podman** | **Host**, **Contenitori**, **Immagini**, **Reti**, **Volumi** | L'agent Podman |
| **Proxmox** | **Nodi**, **Guest** | L'agent Proxmox |
| **VMware** | **Host**, **Macchine virtuali** | L'agent VMware, o un vCenter che colleghi |
| **XCP-ng** | **Host**, **VM** | L'agent XCP-ng |
| **Ceph** | **OSD**, come un muro colorato per stato, e **Pools** | L'agent Ceph |
| **Array di storage** | **Volumi**, e **Hardware** come un muro colorato per stato | L'agent per array di storage |
| **Costi cloud** | **Costo cloud**, un totale, un dettaglio o una tendenza della spesa | I costi che riportano i tuoi [account cloud](/docs/telemetry/cloud-accounts) |

Usali per una pagina che unisca lo stato della tua infrastruttura alla telemetria dei carichi di lavoro che ci girano sopra. Il widget Costo cloud non è un elenco: vedi [Costi cloud](#costi-cloud).

### Network Map

I tuoi siti di rete disegnati sulla mappa del mondo, ciascuno fissato alla propria latitudine e longitudine e colorato in base a come sta. I siti vicini condividono un indicatore con il conteggio stampato all'interno. Punta su un indicatore per leggere come sta ciascuno dei suoi siti, il peggiore per primo. Fai clic per aprire il suo sito oppure, quando ne rappresenta diversi, per sceglierne uno dal loro elenco. Su una dashboard pubblica un indicatore dice la stessa cosa e non apre nessuna pagina.

Un indicatore è rosso quando uno dei suoi siti è offline, ambra quando nessuno è offline ma uno è degradato, verde quando tutti i suoi siti che hanno uno stato sono operativi, e grigio quando nessuno ha ancora uno stato. Un sito che non ha ancora uno stato non cambia mai il colore di un indicatore: passa il puntatore sull'indicatore per leggere quanti dei suoi siti non ne hanno uno. La legenda sotto la mappa nomina i colori, e la (i) alla fine dice quando un indicatore prende ciascuno di essi.

La mappa si inquadra sui siti che ha disegnato: una rete dentro un solo paese riempie l'inquadratura con quel paese, una distribuita su più continenti si apre sul mondo. Abbastanza da vicino, disegna anche i confini di stati e province. Non ci sono controlli di zoom o di spostamento: un riquadro di dashboard è un'immagine, e la pagina Network Map sotto Network è il posto dove ingrandire la mappa e percorrere la gerarchia.

Sopra la mappa indica quanti siti sono offline e quanti degradati, perché un puntino rosso di due pixel tra duecento verdi non è qualcosa che si legga alla distanza da cui si guarda una dashboard. Sotto, una riga di copertura dice che cosa la mappa non mostra: i siti senza coordinate, e se è stato raggiunto il limite di righe.

**Impostazioni**: titolo, vista mappa o elenco, numero massimo di siti disegnati, se stampare i nomi dei siti, e filtri per tipo di sito e per stato. I nomi dei siti si nascondono automaticamente quando la mappa diventa troppo affollata per leggerli; il tooltip continua a nominare ogni indicatore.

Un sito compare solo se ha delle coordinate. Aggiungi latitudine e longitudine sul sito (o importale da un CSV) per fissarlo.

## Costi cloud

### Costo cloud

Quanto costano i tuoi cloud, accanto ai servizi che spendono, per l'intervallo di tempo della dashboard. Legge le stesse cifre di **Cloud → Spesa → Costi** e della pagina di un gruppo di costi, sugli stessi giorni.

- **Copre**: tutti gli account, un **Account**, un **Gruppo di costi** o una **Vista dei costi**. Scegli l'account, il gruppo o la vista nell'impostazione sottostante.
- **Mostra**: un totale rispetto al periodo precedente, un dettaglio delle sue parti più grandi o una tendenza della spesa di ogni giorno.
- **Dettaglia per**: servizi, regioni, account o risorse. Il dettaglio di una vista dei costi elenca i suoi gruppi, e ciò che nessun gruppo prende.
- **Base di costo**: fatturato, ammortizzato o netto. Se vuota, è quella del progetto, con cui si apre Costi.

Le cifre sono nella valuta in cui le mostra Costi: quella in cui è fatturata la maggior parte dei tuoi account, o dollari statunitensi quando i loro cloud ne convertono abbastanza. Vederlo richiede ciò che richiede vedere Costi: ogni utente vede ciò che può leggere. Una dashboard pubblica mostra solo il titolo. Vedi [Costi e risparmi del cloud](/docs/telemetry/cloud-costs#report-ed-esportazioni) per i report e le esportazioni delle stesse cifre.

## Fonti di dati esterne

Il gruppo Fonti di dati esterne disegna un **Grafico**, un **Valore**, un **Indicatore** o una **Tabella** da un sistema che non appartiene a OneUptime: Prometheus, PostgreSQL, MySQL, SQL Server, ClickHouse, Loki, Elasticsearch o qualsiasi API REST. Colleghi il sistema una volta, poi scrivi la query di ogni widget nel linguaggio di quel sistema. [Fonti di dati esterne](/docs/dashboards/data-sources) spiega come. Un valore e una tabella accettano anche le [mappature dei valori](#mappature-dei-valori), e un valore e un grafico possono [seguire un monitor](#seguire-un-monitor).

## Ordinare elenchi e tabelle

Fai clic sull'intestazione di una colonna per ordinare un elenco o una tabella in base a essa: un primo clic ordina come indica la tabella qui sotto, il clic successivo al contrario, e quello dopo riporta il widget al suo ordine. Sulla colonna in base a cui il widget è già ordinato, un clic inverte l'ordine. Una freccia indica la colonna in base a cui sono ordinate le righe.

| Colonna | Primo clic | Clic successivo |
| --- | --- | --- |
| Uno stato o una gravità | Prima i peggiori | Prima i migliori |
| Un orario | Prima i più recenti | Prima i meno recenti |
| Un numero | Prima i più alti | Prima i più bassi |
| Testo | Dalla A alla Z | Dalla Z alla A |

Il peggiore segue l'ordine del tuo progetto: lo stato di un monitor in base alla sua priorità, la gravità e lo stato di un incidente o di un avviso in base all'ordine in cui li tieni, e una risorsa inattiva, non pronta o spenta prima di una sana. La fase di un pod ordina Failed, poi Unknown, poi Pending, poi Running e Succeeded. Lo SLI e il budget di errore di uno SLO, e il VMID di un guest Proxmox, ordinano prima i più bassi.

Viene ordinato l'intero elenco, non solo le righe sullo schermo: un elenco che mostra 25 righe, ordinato con i peggiori prima, mostra i 25 peggiori di tutti. Le righe a pari merito mantengono l'ordine del widget. Una colonna in base a cui un elenco non può essere ordinato per intero, come il messaggio di un evento di sicurezza, non ordina.

### Il tuo ordinamento

Il tuo ordinamento è solo tuo: il tuo browser lo ricorda per quel widget su quella dashboard, così un ricaricamento o il riavvio di uno schermo a parete lo mantengono, e nessun altro lo vede. Il clic che riporta il widget al suo ordine dimentica il tuo ordinamento, e il widget segue poi il suo ordine, anche quando un editor lo cambia in seguito.

### L'ordine che vedono tutti

Per scegliere l'ordine in cui un widget si apre per tutti, modificalo e scegli l'ordine in **Ordina**, oppure fai clic sull'intestazione di una colonna nella sua **Live Preview**, poi fai clic su **Salva modifiche**. Vedi subito il nuovo ordine; chi ha ordinato il widget a modo suo mantiene il proprio ordinamento.

I modelli di dashboard aprono i loro elenchi di host, nodi, pod, servizi Swarm e dispositivi di rete con i peggiori prima.

Tramite l'API e Terraform, l'ordine è l'`arguments.sort` del widget: una colonna e una direzione, per esempio `status:desc`. Un widget elenco rifiuta una colonna che non ha, e l'errore elenca gli ordinamenti che ha.

## Su una dashboard pubblica

Una [dashboard pubblica](/docs/dashboards/sharing) disegna la maggior parte dei widget per i suoi visitatori, e ciascuno mostra solo ciò per cui è stato configurato. Alcuni non possono essere mostrati senza una sessione con accesso:

- **Grafico dei log**, **Grafico delle tracce**, **Tabella delle tracce**, **Eventi di sicurezza**, **Flusso degli eventi di sicurezza**, **Funnel**, **Fidelizzazione degli utenti** e **Costo cloud** indicano al loro posto che non sono disponibili sulle dashboard pubbliche.
- I widget di Fonti di dati esterne mostrano i loro dati quando leggono **Metriche di questo progetto (PromQL)**, mai le loro query. Un widget con un'origine dati esterna viene escluso del tutto da una dashboard pubblica.
- Un widget che [segue un monitor](#seguire-un-monitor) mostra ai visitatori il nome e il colore dello stato finché il monitor non è operativo, e nient'altro del monitor.
- Una colonna nascosta in una tabella del gruppo Fonti di dati esterne non viene mai inviata ai visitatori, nemmeno quando la tabella è ordinata in base a essa.

## Quando un widget non può essere mostrato

Un widget che non può essere disegnato mostra **Impossibile mostrare questo widget** al suo posto, e il resto della dashboard continua a funzionare. Succede quando OneUptime non ha alcun widget del suo tipo (uno che è stato rimosso, scritto in modo errato quando la dashboard è stata creata tramite l'API, o aggiunto da una versione più recente), oppure quando il widget fallisce mentre viene disegnato, per esempio perché le sue impostazioni salvate sono incomplete.

Se puoi modificare la dashboard, fai clic su **Modifica widget** sul widget. La dashboard passa in modalità di modifica con le impostazioni di quel widget aperte: correggile, oppure fai clic su **Elimina widget**, poi su **Salva modifiche**. Un widget che è fallito mentre veniva disegnato offre anche **Riprova**, e viene disegnato di nuovo al prossimo aggiornamento automatico o quando cambi l'intervallo di tempo.

Ai visitatori di una dashboard pubblica viene detto solo che il widget non può essere mostrato.

## Passaggi successivi

:::cards
- [Variabili e filtri della dashboard](/docs/dashboards/variables): Lascia che i visualizzatori puntino i widget su un servizio, un host o un cliente.
- [Fonti di dati esterne](/docs/dashboards/data-sources): Rappresenta Prometheus, SQL, Loki e altro accanto ai tuoi dati.
- [Creare una dashboard](/docs/dashboards/authoring): Aggiungi, disponi e salva i widget.
- [Condivisione e dashboard pubbliche](/docs/dashboards/sharing): Condividi la dashboard fuori dal tuo team.
:::
