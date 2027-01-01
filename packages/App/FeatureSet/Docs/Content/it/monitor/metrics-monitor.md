# Monitor metriche

Un monitor metriche interroga le metriche che le vostre applicazioni e la vostra infrastruttura inviano a OneUptime, le combina con formule quando vi serve un rapporto o un totale, e confronta il risultato con i vostri criteri su un intervallo di tempo mobile. Usatelo per tassi di richieste, rapporti di errori, profondità delle code, CPU, memoria e disco (qualsiasi serie numerica), con un avviso per host o per container quando lo raggruppate.

:::cards
- [Creare il monitor](#creare-un-monitor-metriche): Query, formule, un intervallo di tempo e criteri.
- [Come viene valutato](#come-viene-valutato): Punti dati, formule e aggregazione dei criteri.
- [Esempio pratico](#esempio-pratico-una-coda-che-cresce): Gli stessi dati con ogni aggregazione.
- [Avvisi per serie](#avvisi-per-serie-group-by): Un avviso per host, container o punto di montaggio.
:::

## Come funziona

```mermaid title="Dalle query delle metriche a uno stato, ogni minuto"
flowchart TB
    Src["Applicazioni e host"] -->|OpenTelemetry| Store[("Metriche in OneUptime")]
    Store --> Query["Query a, b<br/>un punto dati per intervallo"]
    Query --> Formula["Formule, come a / b * 100"]
    Formula --> Reduce["Aggregazione del criterio<br/>Media, Massimo, Any Value"]
    Reduce --> Check{"Condizione soddisfatta?"}
    Check -->|Sì| Act["Cambiare lo stato,<br/>avviso o incidente"]
```

Ogni minuto, OneUptime esegue ogni query di metriche del monitor sul suo intervallo di tempo. Una query restituisce un punto dati per intervallo, e le formule combinano le query intervallo per intervallo. Ogni criterio riduce poi i punti dati della query o della formula che controlla (alla loro media, al loro massimo o a un test di ogni punto) e confronta il risultato con la propria soglia.

## Prima di iniziare

- Le vostre applicazioni o la vostra infrastruttura inviano metriche a OneUptime tramite OpenTelemetry. Vedete [OpenTelemetry](/docs/telemetry/open-telemetry).
- Conoscete il nome della metrica e gli attributi su cui volete filtrare o raggruppare. Gli elenchi **Metrica** e **Raggruppa per** offrono solo nomi e attributi che OneUptime ha ricevuto.

## Creare un monitor metriche

:::steps
### Iniziare un nuovo monitor

Andate in **Monitor** e fate clic su **Crea monitor**. Oppure, nell'esploratore delle metriche, costruite il grafico che volete osservare e fate clic su **Crea monitor da questa vista**: il nuovo monitor parte con le sue query.

### Scegliere Metrics

In **Tipo di monitor**, fate clic su **Altri tipi di monitor** e scegliete **Metriche** sotto **Telemetria**, oppure digitate `metrics` nella casella di ricerca. Inserite un **Nome**, poi fate clic su **Avanti**.

### Aggiungere le query delle metriche

In **Metrica da osservare**, scegliete una **Metrica** e come aggregarla con **Aggrega per**. Aprite **Filtri e raggruppamento** per filtrare per attributi o per raggruppare con **Raggruppa per**. Fate clic su **Aggiungi metrica** per un'altra query, o su **Aggiungi formula** per combinarle. Il grafico sotto le query mostra le ultime ore, con il valore della regola come linea rossa, così vedete i valori che la regola controllerà.

### Dire quando avvisare

In **Quando avvisare**, scegliete in **Misurato come** come viene misurata la metrica, poi una **Finestra temporale**, una **Condizione** e un **Valore**. Quando il passaggio ha più di una query o formula, scegliete anche la **Metrica** che la regola legge. La frase sotto di essi ripete la regola con parole semplici.

### Scegliere cosa succede

In **Cosa succede**, scegliete **Crea un avviso**, **Dichiara un incidente** o **Entrambi**, e dategli un titolo e una gravità. Finché la regola corrisponde, il monitor mostra lo stato indicato in **Altri campi**; quando smette di corrispondere, il monitor torna al suo stato predefinito e l'avviso o l'incidente si risolve da solo.

### Creare il monitor

Fate clic su **Crea monitor**. Il monitor si apre sulla sua pagina **Panoramica**, e la sua prima valutazione avviene entro un minuto. La scheda in alto nella pagina mostra ciò che il monitor controlla, così come lo legge, nelle ultime tre ore: il valore di ogni criterio è una linea sulla query o sulla formula che confronta, con il lato che avvisa ombreggiato, e i cambi di stato del monitor e gli incidenti e gli avvisi che apre sono segnati sulla sequenza temporale, così vedete quanto la metrica è vicina a un avviso. Scegliete un altro intervallo di tempo, trascinate su un grafico per ingrandire, oppure cambiate e aggiungete metriche direttamente lì; un valore su una somma o un conteggio è disegnato sugli intervalli i cui punti durano un minuto, così come li conta il monitor.
:::

## Cosa interroga

### Query delle metriche

| Campo | Cosa fa | Predefinito |
| --- | --- | --- |
| **Metrica** | La metrica da interrogare. | Obbligatorio |
| **Aggrega per** | Come i valori di ogni intervallo di tempo vengono combinati in un punto dati: Media, Somma, Min, Max, Conteggio, oppure un percentile (P50, P75, P90, P95 o P99). | Media |
| **Filtra per attributi** (in **Filtri e raggruppamento**) | Solo le serie i cui attributi soddisfano queste condizioni. | Nessun filtro |
| **Raggruppa per** (in **Filtri e raggruppamento**) | Una serie per ogni valore unico di questi attributi (vedete [Avvisi per serie](#avvisi-per-serie-group-by)). | Una sola serie |

Ogni query e ogni formula riceve una variabile (`a`, `b`, `c` e così via) nell'ordine in cui le aggiungete. Un criterio indica con questa variabile la query o la formula che confronta, e non viene salvato se il monitor non ne ha nessuna con quel nome. Un monitor salvato prima che OneUptime lo controllasse può avere ancora un criterio simile: viene invece valutato con la prima query, e la pagina del monitor e il log dei suoi controlli lo dicono finché non ne scegliete un'altra.

### Formule

Una formula combina variabili di query con `+`, `-`, `*`, `/`, `%`, `^` e parentesi, intervallo per intervallo. Potete scrivere le variabili con o senza un `$` davanti:

- `a / b * 100`: la quota di `b` rappresentata da `a`, in percentuale
- `a + b`: due metriche sommate
- `a - b`: la differenza tra le due

### Finestra di tempo mobile

La **Finestra temporale** in **Quando avvisare** stabilisce quanto indietro guarda ogni valutazione: **Ultimo minuto**, **Ultimi 5 minuti**, **Ultimi 10 minuti**, **Ultimi 15 minuti**, **Ultimi 30 minuti**, **Ultima ora**, **Ultime 2 ore**, **Ultime 3 ore**, **Ultime 6 ore**, **Ultime 12 ore**, **Ultime 24 ore**, **Ultimi 2 giorni**, **Ultimi 3 giorni**, **Ultimi 7 giorni**, **Ultimi 14 giorni**, **Ultimi 30 giorni**, **Ultimi 60 giorni**, **Ultimi 90 giorni**, **Ultimi 180 giorni** o **Ultimi 365 giorni**.

Più lunga è la finestra, più largo è ogni intervallo di raggruppamento, quindi un punto dati rappresenta più tempo:

| Finestra temporale | Un punto dati per |
| --- | --- |
| Da Ultimo minuto a Ultime 3 ore | minuto |
| Ultime 6 ore, Ultime 12 ore | 5 minuti |
| Ultime 24 ore | 15 minuti |
| Ultimi 2 giorni, Ultimi 3 giorni | 30 minuti |
| Ultimi 7 giorni | ora |
| Ultimi 14 giorni, Ultimi 30 giorni | giorno |
| Da Ultimi 60 giorni a Ultimi 180 giorni | settimana |
| Ultimi 365 giorni | mese |

## Come viene valutato

- **Ogni minuto.** Un monitor metriche non viene controllato da sonde, quindi non ha un intervallo da impostare né una pagina **Sonde e intervallo**.
- **Prima le query, poi le formule.** Ogni query restituisce un punto dati per intervallo di raggruppamento dell'intervallo di tempo, secondo il suo **Aggrega per**. Le formule vengono calcolate per ogni intervallo a partire dai punti dati delle query. Una query che conta ciò che è successo, la somma o il conteggio di un contatore o di un istogramma, conta 0 in un intervallo in cui non ha alcun punto dati, una volta che l'intervallo è finito da un minuto, quindi una quota di errori è 0% dove nulla è fallito. Un indicatore, una media o un percentile senza punto dati è sconosciuto, e la formula tralascia quell'intervallo.
- **Poi la misura della regola.** La regola riduce i punti dati della sua metrica a ciò che confronta con il suo valore, come dice **Misurato come**:

| Misurato come | Nei criteri personalizzati | La condizione viene verificata su… |
| --- | --- | --- |
| La media | Media | la media dei punti dati |
| La somma | Somma | la somma dei punti dati |
| Il valore più alto | Maximum Value | il punto dati più alto |
| Il valore più basso | Minimum Value | il punto dati più basso |
| Ogni valore (l'intera finestra) | All Values | ogni punto dati: tutti devono soddisfare la condizione e coprire tutto l'intervallo di tempo |
| Un valore qualsiasi (in qualsiasi momento) | Any Value | ogni punto dati: basta che uno soddisfi la condizione |

- **Criteri dall'alto verso il basso.** In un monitor senza Group By decide il primo criterio che corrisponde, quindi mettete per primo il più grave. Un monitor raggruppato controlla ogni criterio per ogni serie (vedete [La valutazione dei criteri cambia](#la-valutazione-dei-criteri-cambia)).
- **Nessun dato non è zero.** Quando la query non restituisce punti dati nell'intervallo, la regola fa ciò che dice **Se non ci sono dati**, in **Altri campi** di **Quando avvisare**: **Niente** (il predefinito: la regola non corrisponde), **Contare come zero** o **Avvisare, come se corrispondesse**. La media e i percentili di un istogramma non hanno alcun punto dati finché non viene misurato nulla: un servizio senza richieste non ha un tempo di risposta.
- **Una serie che finisce equivale all'assenza di dati.** Quando il receiver Prometheus di un collector non riesce più a leggere una serie, perché la sua raccolta è fallita o la serie è scomparsa, invia un marcatore di obsolescenza: un punto dati senza valore. La serie finisce lì. Un marcatore non è mai un valore pari a 0: un intervallo di raggruppamento che contiene solo marcatori non ha alcun punto dati, e un marcatore accanto a valori reali non ne cambia nessuno. Quindi una raccolta fallita non fa mai scattare una regola che avvisa sotto una soglia, e una regola che avvisa del silenzio scatta non appena l'intervallo di tempo non contiene altro che marcatori.
- **Ogni valore richiede tutto l'intervallo di tempo.** Una serie soddisfa una regola misurata come **Ogni valore (l'intera finestra)** solo quando i suoi punti dati coprono l'intervallo di tempo, dal suo inizio a ora, senza un vuoto di più di un punto dati mancante. I dati che continuano ad arrivare in ritardo (quelli di CloudWatch, o quelli di un collector il cui orologio è indietro) contano fin dove arrivano, e l'avviso o l'incidente indica con quanto ritardo arrivano. Un host, un container o un deployment che ha appena iniziato a inviare dati, o che è rimasto in silenzio per un po', attende di avere i dati di un intero intervallo di tempo, e il log di valutazione indica a che punto è: `Waiting for 15 minutes of data: 2 of 15 minutes so far`. Una serie il cui avviso o incidente è già aperto viene giudicata solo sui suoi punti dati, quindi un breve vuoto nei suoi dati non lo risolve. Se la metrica invia dati meno spesso di quanto duri l'intervallo di tempo, un singolo punto dati vale per tutto l'intervallo una volta che ha qualche minuto; per giudicare quanto dura un valore, l'intervallo di tempo deve coprire almeno due intervalli di invio.
- **L'interruzione di OneUptime stesso non è silenzio.** Finché l'intervallo di tempo contiene un periodo in cui OneUptime stesso non riceveva dati (si stava riavviando, veniva aggiornato o recuperava un arretrato), il controllo attende: lo stato non cambia e nessun incidente o avviso viene aperto o risolto, qualunque cosa dica **Se non ci sono dati**. Vedete [Quando OneUptime non riceve dati](/docs/monitor/when-oneuptime-is-not-receiving).
- **Un controllo ha dei limiti.** Un monitor può avere fino a 50 query e 50 formule, una query fino a 50 filtri sugli attributi, e un filtro può cercare un testo di al massimo 2.000 caratteri. Le query di un controllo hanno insieme quattro minuti e mezzo, e ciò che trovano può occupare fino a 384 MB di memoria: di norma abbastanza per due query da 100.000 punti dati ciascuna con una formula di entrambe. Un monitor che supera uno di questi limiti non viene giudicato: non apre e non risolve nulla, e i suoi log dicono di quale limite si tratta. Se dura un'ora, i proprietari del monitor vengono avvisati una volta. In quel caso filtrate le query, raggruppate per meno attributi o distribuitele su più monitor. Su un server self-hosted, `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` nelle [impostazioni](/docs/self-hosted/settings-reference) concede più memoria a un controllo.

## Criteri

Questi monitor valutano sempre il **Valore della metrica**: il valore aggregato della query di metriche o della formula configurata. **Quando avvisare** imposta un criterio a partire da **Misurato come**, **Finestra temporale**, **Condizione** e **Valore**. Quando la metrica ha un'unità, scegliete l'unità del valore accanto. La sua **Condizione** è **Sopra**, **Pari o superiore a**, **Sotto**, **Pari o inferiore a**, **Esattamente**, **Tutto tranne**, **Insolitamente alto**, **Insolitamente basso**, **Insolitamente alto o basso**, **Previsto sopra** o **Previsto sotto**. Per più criteri, come fasce di gravità, fate clic su **Modifica come criteri personalizzati** in **Altri campi** di **Cosa succede**: lì ogni criterio ha una **Metrica**, un'**Aggregazione**, una **Condizione** e una **Soglia**.

| Condizione | Corrisponde quando il valore è… |
| --- | --- |
| **Maggiore di** | sopra la soglia |
| **Maggiore o uguale a** | pari alla soglia o superiore |
| **Minore di** | sotto la soglia |
| **Minore o uguale a** | pari alla soglia o inferiore |
| **Uguale a** | esattamente la soglia |
| **Diverso da** | tutto tranne la soglia |
| **Anomalmente alto** | sopra l'intervallo atteso per quest'ora della settimana |
| **Anomalmente basso** | sotto quell'intervallo |
| **Anomalo** | fuori da quell'intervallo, in un senso o nell'altro |
| **Previsto sopra** | è diretto sopra la soglia: la sua tendenza la supera entro la fine di **Orizzonte** |
| **Previsto sotto** | è diretto sotto la soglia, entro la fine di **Orizzonte** |
| **Nessun dato** | assente: la query non ha inviato nulla nella finestra |
| **Dati presenti** | presente: la query ha inviato qualcosa nella finestra |

Le condizioni di anomalia non hanno soglia. **Quando avvisare** mostra invece **Sensibilità** (Basso, Medio, quella predefinita, oppure Alto), e i criteri personalizzati anche una **Finestra di riferimento** (14 giorni, quella predefinita, 28, 60 o 90), e ogni punto dati viene confrontato con la stessa ora della settimana nei giorni precedenti, fin dove arriva quella finestra. Ciò che accade adesso non fa mai parte di questo confronto, quindi un cambiamento che dura continua ad avvisare finché, una settimana dopo, non è entrato in quei giorni precedenti. Finché quell'ora della settimana non ha due settimane di storico, il criterio sta ancora imparando e non genera avvisi.

Le condizioni di previsione confrontano la direzione della metrica con la soglia, così un disco che si riempie un po' ogni giorno avvisa giorni prima di essere pieno. Ogni controllo traccia una retta attraverso i punti dati di ogni serie nella **Finestra temporale** e la prolunga fin dove indica **Orizzonte**, da 1 ora a 30 giorni: una settimana se non lo cambi. Il criterio corrisponde quando quella retta ha superato la soglia alla fine di quel tempo, e il suo incidente dice dove è diretta la metrica e quando supera la soglia. Scegli una finestra lunga, come **Ultimi 7 giorni**, così la retta segue come cresce la metrica e non i suoi alti e bassi giornalieri. Una serie viene prevista quando i suoi dati coprono metà della finestra, e non più quando i suoi dati smettono di arrivare. Per essere avvisato prima che un filesystem si riempia, osserva `system.filesystem.utilization` con Max, raggruppato per host e punto di montaggio, e avvisa quando si prevede che superi il 90% entro 7 giorni.

Con che cosa viene confrontato un punto dati dipende dalla query:

- **I suoi servizi.** Un monitor che nomina dei servizi viene confrontato solo con quei servizi. Uno che non ne nomina nessuno viene confrontato con tutti i servizi che riportano la metrica.
- **Una media, un minimo, un massimo o un percentile di una metrica semplice** viene confrontato con i campioni della metrica, fin dove arriva la **Finestra di riferimento**.
- **Una somma o un conteggio, e qualsiasi query su un istogramma,** viene confrontato con i punti dati della query stessa, e così anche un percentile della metrica `_bucket` di un istogramma di Prometheus. Questi punti vengono conservati quanto le vostre metriche, quindi il confronto non va più indietro di così: 15 giorni, se non l'avete cambiato.
- **Una query filtrata o raggruppata per un attributo** viene confrontata con i propri punti dati, ogni serie con i suoi, così un host viene giudicato da ciò che fa quell'host. Arrivano indietro fin dove vengono conservate le vostre metriche. Se sono meno di due settimane, una media, un minimo, un massimo o un percentile viene invece confrontato con tutte le serie dei suoi servizi, il che nota solo un cambiamento abbastanza grande da uscire dall'intervallo di tutte, e una somma, un conteggio o una query su un istogramma continua a imparare. Un percentile di un istogramma, tranne quello di una metrica `_bucket` di Prometheus, continua sempre a imparare. Un monitor suddiviso in più di 5.000 serie viene trattato come se le vostre metriche fossero conservate per meno di due settimane.

Una somma o un conteggio conta come basso solo su un punto dati completo seguito da un altro punto completo, perché i più recenti si stanno ancora riempiendo. Una finestra di un minuto può quindi trovarne solo uno alto.

Un monitor metriche creato in Crea monitor parte con una regola sulla sua prima query: **La media** in **Ultimi 5 minuti**, **Sopra** il **Valore** che inserite, e **Crea un avviso**.

Un nuovo monitor metriche creato tramite l'API o Terraform ha solo i criteri che gli date. Senza criteri non viene mai valutato e resta nello stato in cui è partito. Questi due sulla sua prima query sono un inizio, entrambi con l'aggregazione **Qualsiasi valore**:

| Criterio | Condizione | Effetto |
| --- | --- | --- |
| Verifica se … è offline | **Uguale a** `0` | Mette il monitor offline e dichiara un incidente, risolto automaticamente |
| Verifica se … è online | **Maggiore di** `0` | Mette il monitor online |

> [!NOTE]
> Il criterio offline scatta su un valore riportato pari a 0, non sul silenzio. Per essere avvisati quando una metrica smette di arrivare, impostate il suo **Se nessun dato** su **Trigger**.

## Esempio pratico: una coda che cresce

Volete un incidente quando la coda di checkout resta profonda. La query `a` è il gauge `checkout.queue.depth`, con **Aggrega per** Max, e la **Finestra temporale** è **Ultimi 5 minuti**. Una valutazione vede questi cinque punti dati di un minuto:

| Minuto | 10:01 | 10:02 | 10:03 | 10:04 | 10:05 |
| --- | --- | --- | --- | --- | --- |
| `a` | 640 | 980 | 1.500 | 1.620 | 1.100 |

Una regola **Sopra** `1000` dà una risposta diversa per ogni scelta di **Misurato come**:

| Misurato come | Confrontato con 1.000 | Corrisponde? |
| --- | --- | --- |
| La media | 1.168 | Sì |
| La somma | 5.840 | Sì |
| Il valore più alto | 1.620 | Sì |
| Il valore più basso | 640 | No |
| Ogni valore (l'intera finestra) | 640, 980, 1.500, 1.620, 1.100 | No: due punti non superano 1.000 |
| Un valore qualsiasi (in qualsiasi momento) | 640, 980, 1.500, 1.620, 1.100 | Sì: 1.500 lo supera |

**La media** avvisa per un ingorgo prolungato e ignora un singolo minuto profondo; **Ogni valore (l'intera finestra)** aspetta che ogni minuto dell'intervallo sia profondo; **Un valore qualsiasi (in qualsiasi momento)** avvisa al primo minuto profondo.

## Avvisi per serie (Group By)

**Raggruppa per** su una query di metriche divide quella query in una serie per ogni valore unico dell'attributo (una per host, una per container, una per punto di montaggio), e un monitor con Group By impostato valuta ogni serie in modo indipendente. Quest'unica impostazione fa la differenza tra «la flotta non sta bene» e «`prod-db-01` non sta bene».

### Un avviso per gruppo

Con Group By su `host.name`, un monitor dell'uso del disco che sorveglia cinquanta host genera **un avviso (o un incidente) per ogni host oltre la soglia**. L'host A che si riempie apre il proprio avviso; l'host B che si riempie dieci minuti dopo apre un secondo avviso, separato, accanto al primo.

Senza Group By, lo stesso monitor è un singolo scalare: la query riduce tutti gli host a un solo numero e il monitor genera **un solo avviso per l'intero monitor**. Finché quell'avviso è aperto, un secondo host oltre la soglia non produce nulla (il monitor sta già avvisando, quindi non c'è niente di nuovo da generare) e il tecnico reperibile non viene mai a sapere dell'host B. **Impostare Group By è il modo per avere avvisi per host.** Se volete essere avvisati per host, per container o per punto di montaggio, impostatelo.

### Risoluzione indipendente

Ogni avviso per gruppo segue il proprio gruppo. Quando l'host A torna sotto la soglia, il suo avviso si risolve per conto proprio, e quello dell'host B resta aperto finché l'host B non si riprende. Il ripristino di un gruppo non chiude mai l'avviso di un altro.

Un gruppo che non invia nulla non si è ripreso. Quando le sue etichette nominano un host, un cluster, un database o un'altra risorsa che OneUptime elenca, e di quella risorsa non si sa nulla mentre altre inviano dati, il suo avviso resta aperto e il monitor mantiene lo stato che ha per causa sua. La valutazione nei log del monitor nomina la risorsa e dice da quando è silenziosa. L'avviso si risolve quando la risorsa invia di nuovo dati e sta bene, viene archiviata o è rimasta silenziosa per 24 ore. Un gruppo che termina mentre la sua risorsa invia ancora dati, come un pod eliminato o un disco smontato, si risolve da solo. Con **Se nessun dato** su **Treat As Zero** un gruppo silenzioso conta come 0, quindi il suo avviso si risolve, a meno che anche 0 soddisfi il criterio.

Un monitor raggruppato per host, cluster o un'altra risorsa elencata si accorge anche di una che smette di inviare dati, quando il suo criterio dice che cosa significano i dati mancanti. Si aspetta dati da 10.000 risorse al massimo, le prime per nome. Se sono di più, una delle altre può restare in silenzio senza un avviso, e la valutazione lo dice.

### Molti gruppi insieme

Un controllo apre l'avviso di un criterio per 50 gruppi al massimo, e il suo incidente per 50 al massimo. Quando più gruppi superano la soglia insieme, come quando cade un nodo con tutti i suoi pod, i primi 50 ricevono il proprio, e per gli altri si apre un avviso (o un incidente) in più: il titolo dice per quanti gruppi vale e la descrizione li elenca. Finché è aperto, quei gruppi non aprono nulla di proprio, e si risolve quando nessuno di loro è più oltre la soglia. Un gruppo che supera la soglia più tardi riceve il proprio, come ogni gruppo.

### Ogni serie nella panoramica

La **Panoramica** del monitor elenca in **Serie** ogni serie letta dal suo ultimo controllo: le etichette della serie, come le nominano i suoi avvisi, il suo ultimo valore, i criteri che soddisfa e il suo incidente o avviso aperto. Una serie che mantiene lo stato del monitor mostra **Mantiene lo stato**. Un monitor con molte serie ne elenca 50, prima quelle che mantengono lo stato o soddisfano un criterio, e dice quante sono.

### Cosa conserva ogni avviso

Ogni avviso o incidente aperto per un gruppo conserva il controllo che lo ha aperto solo per quel gruppo: la sua serie, i suoi punti e il riepilogo della valutazione. Nessun controllo conservato supera 256 KB, e i log di uno che è stato ridotto per rientrarvi lo dicono.

Gli avvisi e gli incidenti aperti prima conservavano tutti i gruppi della valutazione, fino a decine di megabyte ciascuno, sul record e di nuovo su ognuno dei suoi cambi di stato. Dopo l'aggiornamento, un job eseguito ogni ora li riduce poco alla volta, conservando il gruppo di ciascun record, finché non ne resta nessuno.

> [!NOTE]
> In un'installazione self-hosted, PostgreSQL riutilizza lo spazio lasciato dai controlli ridotti, ma non lo restituisce al disco. Per ridurre il database una volta ridotti, eseguite `VACUUM FULL` sulle tabelle più grandi in una finestra di manutenzione, perché blocca ogni tabella mentre la riscrive, oppure usate `pg_repack`, che non la blocca.

### La valutazione dei criteri cambia

- **I monitor raggruppati valutano ogni criterio.** Così livelli di gravità diversi possono scattare su gruppi diversi nello stesso momento: con «Critical: maggiore di 95» sopra «Warning: maggiore di 80», un host al 96% apre un avviso critico mentre un host all'85% apre un avviso di warning, nello stesso controllo. Un host che supera entrambi i livelli riceve comunque esattamente un avviso, quello del primo criterio che corrisponde, quindi **ordinate i criteri dal più grave al meno grave**. I livelli sono criteri sulla stessa metrica che differiscono solo nelle soglie. Criteri su metriche diverse aprono ciascuno il proprio avviso: un host che supera la sua soglia di CPU e la sua soglia di memoria nello stesso controllo riceve due avvisi.
- **I monitor non raggruppati si fermano al primo criterio che corrisponde.** Scatta solo quel criterio, un motivo in più per mettere il criterio di avviso sopra quello di buona salute: un criterio di buona salute ampio messo per primo corrisponde quasi a ogni controllo e impedisce che il criterio di avviso sotto venga mai valutato.
- **Lo stato di un monitor raggruppato torna con le serie che lo hanno cambiato.** Il monitor ha un solo stato, impostato dal primo criterio che corrisponde tra quelli che cambiano lo stato: un preavviso che si limita ad avvisare non ne imposta nessuno. Un criterio che lo riporta soltanto al suo **Stato predefinito del monitor**, senza aprire avvisi né incidenti, attende le serie che hanno soddisfatto un criterio che imposta un altro stato, e corrisponde quando ciascuna di esse lo soddisfa: un host che non è mai stato vicino alla soglia non riporta indietro il monitor. Fino ad allora il monitor mantiene il suo stato, anche quando nessun criterio che cambia lo stato corrisponde, così un criterio di buona salute poco sotto la soglia impedisce a una serie che oscilla intorno a essa di far cambiare continuamente lo stato. L'avviso di ogni serie continua a risolversi per conto proprio.

| Host | Disco usato | Critical (> 95) | Warning (> 80) | Avviso generato |
| --- | --- | --- | --- | --- |
| `prod-db-01` | 96% | Sì | Sì | Critical |
| `prod-db-02` | 85% | No | Sì | Warning |
| `prod-db-03` | 40% | No | No | Nessuno |

### Scegliere un attributo per raggruppare

Raggruppate per un attributo che identifichi davvero una cosa distinta per cui avvisereste qualcuno: l'attributo dell'host per una metrica di host su tutta la flotta, l'attributo del container o del pod per una metrica di container, l'attributo del punto di montaggio o del dispositivo per una metrica di file system o di I/O del disco, l'attributo dell'interfaccia per una metrica di rete. L'elenco **Raggruppa per** viene riempito con gli attributi che il vostro collector invia davvero, quindi scegliete dall'elenco invece di digitare una chiave a mano.

Non raggruppate una metrica che è già un singolo scalare per l'intero sistema (un flag di leader dell'intero cluster, un arretrato dello scheduler o la CPU di un singolo host in un monitor per un solo host). Raggrupparla produce esattamente una serie e non cambia nulla tranne i titoli degli avvisi.

I valori dell'attributo di raggruppamento sono disponibili anche come [variabili di modello](/docs/monitor/incident-alert-templating) nel titolo, nella descrizione e nelle note di rimedio dell'avviso o dell'incidente: raggruppare per `host.name` permette al titolo di dire `Disk almost full on {{host.name}}`.

## Avvisare su un'espressione PromQL

Un passaggio può osservare un'espressione PromQL invece di query di metriche: il linguaggio di query di Prometheus, sulle metriche del vostro progetto, come nella pagina [PromQL](/docs/telemetry/promql). Ogni serie che l'espressione restituisce viene giudicata da sola, come quelle di una query raggruppata: apre il proprio avviso o il proprio incidente, che si risolve quando quella serie si riprende o non viene più restituita.

:::steps
### Passare a PromQL

In **Metrica da osservare**, fate clic su **PromQL**. **Generatore di query** torna alle query di metriche.

### Scrivere l'espressione

Scrivetela, per esempio `sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))`, oppure partite da **Aggiungi il nome di una metrica**. Il grafico sotto disegna ogni serie nella finestra temporale e dice cosa non va in un'espressione che non viene eseguita e [perché una non trova nulla](/docs/telemetry/promql#quando-una-query-non-trova-nulla).

### Impostare la regola

In **Quando avvisare**, scegliete in **Misurato come** come viene misurata ogni serie, poi una **Finestra temporale**, una **Condizione** e un **Valore**, come per le query di metriche. L'espressione viene valutata a ogni minuto della finestra, quindi **Ogni valore (l'intera finestra)** su **Ultimi 5 minuti** chiede a una serie di superare la soglia per cinque minuti, come `for: 5m` in una regola di avviso di Prometheus. Una finestra più lunga di un'ora viene invece valutata da 30 a 60 volte, a intervalli uguali, quella di un giorno ogni 24 minuti: ciò che accade tra due valutazioni non viene visto.
:::

- **Un confronto nell'espressione** tiene solo le serie per cui è vero: `rate(errors_total[5m]) > 0.1` restituisce le serie sopra 0.1, e nessun'altra. Fate clic su **Sposta in Quando avvisare** per farne il confronto della regola: il grafico mostra allora ogni serie, e la regola le giudica una per una. Finché il confronto resta nell'espressione, **Ogni valore (l'intera finestra)** chiede che sia vero a ogni minuto valutato. Un minuto in cui non lo è, benché i dati ci siano, fa ripartire l'attesa da capo e risolve l'avviso, come in Prometheus, e il log del monitor indica quel minuto. Un minuto senza dati non fa nessuna delle due cose.
- **Ogni serie viene giudicata a ogni controllo.** Un controllo conserva fino a 60.000 punti dati, per esempio quelli di 1.000 serie in un'ora o di 12.000 in 5 minuti. Quando l'espressione ne restituisce di più, conserva prima le serie con un avviso o un incidente aperto, poi quelle che soddisfano un criterio. Solo quando già queste sono troppe alcune vengono lasciate fuori: in quel controllo per loro nulla si apre né si risolve, e il log del monitor dice quante sono. In quel caso aggregate l'espressione con `sum by (...)`, aggiungete dei selettori di etichette o accorciate la finestra temporale.
- **Valgono i limiti di ogni query PromQL**, sulle metriche dei servizi che il monitor nomina, oppure di tutto il progetto se non ne nomina nessuno.
- **I suoi grafici disegnano l'espressione.** La scheda in cima alla pagina **Panoramica** del monitor disegna ogni serie che l'espressione restituisce, e un incidente o un avviso che apre disegna la sola serie che lo ha aperto, con il valore del criterio come linea e il lato che genera avvisi ombreggiato. La leggono come potete leggerla voi, con gli stessi limiti della pagina [PromQL](/docs/telemetry/promql).
- **I suoi cambi di stato rimandano ai log e alle tracce della serie.** **Visualizza causa** nella **Cronologia di stato** del monitor e la notifica del cambio terminano con dei link ai log e alle tracce della serie che ha impostato lo stato. I link filtrano per gli attributi da cui provengono le etichette della serie, così come li conservano i log e gli span: `resource_host_name` è `resource.host.name`, e `job` è il nome del suo servizio. Un'etichetta che non proviene da un solo attributo viene lasciata fuori: quella creata dall'espressione, come fa `label_replace`, quella che hanno solo le metriche, come `le` e `quantile`, e quella prodotta da due attributi con nomi diversi. Ogni link dice per cosa filtra e cosa lascia fuori.
- **Le condizioni di anomalia non sono offerte**: un'espressione non ha una cronologia propria con cui confrontarsi. Le condizioni di previsione sì.

## Risoluzione dei problemi

:::details Il grafico mostra un superamento, ma il monitor non ha avvisato
Controllate prima **Misurato come**: **Ogni valore (l'intera finestra)** corrisponde solo quando ogni punto dati dell'intervallo supera il valore, e **La media** smussa un picco breve. **Ogni valore (l'intera finestra)** attende anche che una serie abbia dati per tutto l'intervallo di tempo, quindi un host o un deployment che ha appena iniziato a inviare dati non viene ancora giudicato. Controllate poi che la regola legga la query o la formula che intendete (`a` non è la formula `c`) e che il **Valore** sia nell'unità che pensate.
:::

:::details La metrica ha smesso di arrivare e non è successo nulla
Un intervallo senza punti dati non è un valore pari a 0. Con **Se non ci sono dati** al suo valore predefinito, **Niente**, la regola non corrisponde. Impostatelo su **Avvisare, come se corrispondesse** in **Altri campi** di **Quando avvisare** per essere avvisati del silenzio.
:::

:::details Ricevo un solo avviso per tutta la flotta
La query non ha **Raggruppa per**, quindi tutti gli host vengono ridotti a un solo numero. Raggruppate la query per l'attributo dell'host, del container o del punto di montaggio (vedete [Avvisi per serie](#avvisi-per-serie-group-by)).
:::

:::details Un criterio di anomalia non scatta mai
Sta ancora imparando: l'ora della settimana con cui confronta non ha ancora due settimane di storico. Una query filtrata o raggruppata per un attributo impara dalla propria serie, quindi un nuovo host o pod deve imparare, da qualunque tempo la metrica stia inviando dati. Un percentile di un istogramma, tranne quello di una metrica `_bucket` di Prometheus, continua a imparare per sempre, e così una somma, un conteggio o una query su un istogramma filtrati o raggruppati per un attributo se le vostre metriche vengono conservate per meno di due settimane: non esiste uno storico con cui confrontarli.
:::

## Passaggi successivi

:::cards
- [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating): Inserire l'host e il valore nei titoli degli avvisi.
- [Monitor log](/docs/monitor/logs-monitor): Avvisare sul volume e sul contenuto dei log, per gruppo.
- [Monitor host](/docs/monitor/host-monitor): Controlli pronti di CPU, memoria e disco per i vostri host.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Inviare metriche a OneUptime.
:::
