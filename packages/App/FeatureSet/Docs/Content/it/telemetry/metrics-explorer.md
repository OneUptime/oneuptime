# Esploratore metriche

Le metriche sono i numeri che i vostri servizi e la vostra infrastruttura riportano nel tempo: numero di richieste, latenze, CPU, profondità delle code. L'esploratore metriche elenca ogni metrica che il vostro progetto riceve, ne rappresenta qualsiasi in un grafico, le combina con formule e trasforma un grafico in un monitor o in un widget di dashboard.

:::cards
- [Trovare una metrica](#trovare-una-metrica): Cercare nell'elenco dei nomi delle metriche.
- [Rappresentare una metrica](#rappresentare-una-metrica): Aggregare, filtrare e raggruppare una query.
- [Combinare query con una formula](#combinare-query-con-una-formula): Tassi di errore e altri rapporti.
- [Usare ciò che avete rappresentato](#usare-ciò-che-avete-rappresentato): Un monitor, un widget di dashboard o un link.
- [Migliorare le metriche e aggiungere quelle mancanti con l'IA](#migliorare-le-metriche-e-aggiungere-quelle-mancanti-con-lia): Pull request che correggono le vostre metriche e aggiungono quelle che mancano a un servizio.
:::

## Come funziona l'esploratore

L'esploratore ha due livelli. La scheda **Visualizzatore** elenca le metriche che il vostro progetto riceve. Fate clic su una, e l'esploratore metriche si apre con una query per essa: una metrica, come aggregarla e come filtrarla e raggrupparla. Ogni query è una variabile, `a`, `b` e così via, che una formula può usare.

```mermaid title="Dalle query delle metriche a un grafico, un monitor o una dashboard"
flowchart TB
    a["Query a: richieste,<br/>aggregate con Sum"] --> f["Formula:<br/>$b / $a * 100"]
    b["Query b: errori,<br/>aggregati con Sum"] --> f
    f --> chart["Grafico: tasso di<br/>errore in percentuale"]
    chart --> monitor["Un monitor di metriche"]
    chart --> dash["Un widget di dashboard"]
```

L'esploratore ha sei schede:

| Scheda | A cosa serve |
| --- | --- |
| **Visualizzatore** | L'elenco delle metriche, ciascuna con un piccolo grafico e il suo ultimo valore. Si apre sull'ultima ora. |
| **Analisi** | Quali servizi riportano metriche, e quante. |
| **IA** | I problemi che OneUptime trova nelle vostre metriche (troppi valori, bucket dell'istogramma non adatti, metriche mancanti), e ciò che OneUptime AI ha fatto al riguardo. Vedete [Migliorare le metriche e aggiungere quelle mancanti con l'IA](#migliorare-le-metriche-e-aggiungere-quelle-mancanti-con-lia). |
| **PromQL** | Interrogate le vostre metriche con PromQL, il linguaggio di query di Prometheus, e collegatevi Grafana. Vedete [Interrogare le metriche con PromQL](/docs/telemetry/promql). |
| **Guida alla configurazione** | Come inviare metriche con OpenTelemetry, usando una delle vostre chiavi di acquisizione. |
| **Impostazioni** | **Regole pipeline** e **Regole di registrazione**: che cosa succede alle metriche quando arrivano. |

## Prima di iniziare

- **Metriche in arrivo.** Inviatele con [OpenTelemetry](/docs/telemetry/open-telemetry), oppure da un agente come il [collector OpenTelemetry per host](/docs/telemetry/host-otel-collector) o l'[agente Kubernetes](/docs/telemetry/kubernetes-agent). Finché non arrivano i primi dati, questa pagina offre **Configurazione guidata**, che vi porta dai primi log, metriche e tracce fino agli avvisi su di essi, accanto a **Invia le tue prime metriche**, la sola guida all'installazione.
- **Un ruolo che può leggere la telemetria.** Proprietario del progetto, Amministratore del progetto, Membro del progetto, Visualizzatore, Amministratore della telemetria, Membro della telemetria o Visualizzatore della telemetria, oppure un ruolo personalizzato con il permesso Read Metrics. Vedere [Telemetria](/docs/permissions/index#telemetria) per sapere quali metriche legge.

## Trovare una metrica

Aprite **Prodotti → Osservabilità → Metriche**. Il **Visualizzatore** elenca ogni metrica che il vostro progetto ha ricevuto, per nome, ciascuna con un piccolo grafico dell'intervallo di tempo e il suo ultimo valore.

- Cercate i nomi con parole semplici o `name:`, ad esempio `name:http.server` trova `http.server.request.duration`. Vedere [Sintassi di ricerca](/docs/telemetry/search-syntax#metriche).
- Filtrate per **Servizio** nella barra laterale per vedere solo le metriche riportate da un servizio. Fate clic sul segno meno accanto a un servizio per nascondere invece le metriche che riporta.
- Fate clic su una metrica per rappresentarla nell'esploratore metriche.

## Rappresentare una metrica

:::steps
### Aprire la metrica

Fate clic sulla metrica nel **Visualizzatore**. L'esploratore si apre con una query, `a`, per l'intervallo di tempo e i filtri dell'elenco.

### Scegliere come aggregarla

In **Aggrega per**, scegliete come vengono combinati i valori di ogni punto del grafico: Avg, il predefinito, Sum, Min, Max, Count, oppure un percentile, P50, P75, P90, P95 o P99. Il percentile di una metrica istogramma, come la durata di una richiesta, viene calcolato dai suoi bucket.

### Filtrarla e raggrupparla

Aprite **Filtri e raggruppamento**. **Filtra per attributi** conserva i punti dati i cui attributi corrispondono, come una determinata `http.route`, e **Raggruppa per** disegna una linea per ogni valore degli attributi scelti, come una linea per host.

### Regolare il grafico

Aprite **Impostazioni di visualizzazione** per scegliere il **Tipo di grafico** (linea, area o barre), tracciare una **Soglia di avviso** e una **Soglia critica** sul grafico, oppure attivare **Converti in tasso al secondo**.
:::

> [!TIP]
> Un contatore che cresce soltanto, come `system.disk.io`, si legge meglio come tasso. Attivate **Converti in tasso al secondo** per mostrare quanto velocemente cambia invece del suo totale progressivo; l'esploratore lo suggerisce quando riconosce un contatore del genere.

Un istogramma, come la durata di una richiesta, si legge da ciò che è stato misurato in ogni passo del grafico, anche quando il vostro servizio invia totali progressivi, come fanno gli SDK di OpenTelemetry e Prometheus se non si indica altro. La media, il conteggio e i percentili di un passo sono quelli delle sue sole richieste, e un passo senza richieste non ha né media né percentile. **Count** con **Converti in tasso al secondo** mostra le richieste al secondo. Un totale progressivo non contiene il valore più basso e il più alto di un passo, quindi **Min** e **Max** li leggono dai bucket che si sono riempiti in quel passo, con la precisione dei bucket.

Ogni query disegna il proprio grafico. Per disegnare una query sullo stesso grafico della precedente, attivate **Sovrapponi alla query precedente** nelle sue **Impostazioni di visualizzazione**.

Un grafico sovrapposto legge il suo asse dei valori di sinistra nell'unità della sua prima query, e vi converte una query in un'altra unità dello stesso tipo, come megabyte su un grafico in gigabyte. Una query in un'unità di un altro tipo, come byte su un grafico in percentuale, viene disegnata su un secondo asse dei valori a destra del grafico, nella sua unità, e la legenda sotto il grafico indica su quale asse è disegnata ciascuna serie. Solo un terzo tipo di unità non rientra in nessuno dei due assi: viene disegnata su una scala propria, senza asse, e sia il grafico sia l'interruttore lo indicano. Leggi i suoi valori nella legenda e nel tooltip.

## Combinare query con una formula

:::steps
### Aggiungere le query

Fate clic su **Aggiungi metrica** per ogni metrica che vi serve. Le nuove query sono `b`, `c` e così via.

### Aggiungere una formula

Fate clic su **Aggiungi formula** e scrivete la **Formula** con le variabili delle query, gli operatori `+`, `-`, `*`, `/`, `%` e `^`, e le parentesi. Per un tasso di errore in percentuale, scrivete `$b / $a * 100`.
:::

Una variabile si può scrivere con o senza il suo `$`, in maiuscolo o minuscolo. Una formula che nomina una query non definita lo segnala invece di disegnare.

Una query che conta ciò che è successo, la somma o il conteggio di un contatore o di un istogramma, non ha alcun punto dati in un passo in cui non è successo nulla, quindi una formula la legge come 0 lì: `$b / $a * 100` disegna 0 in un passo senza errori. Un indicatore, una media o un percentile senza punto dati è sconosciuto, e la formula tralascia quel passo. Tralascia anche un passo in cui nessuna delle sue query ha un punto dati, e uno terminato meno di un minuto fa, i cui ultimi punti dati potrebbero essere ancora in arrivo.

Una serie che un collector ha contrassegnato come obsoleta, perché la sua raccolta è fallita o la serie è scomparsa, non ha alcun punto dati da quel momento fino al suo valore successivo. Un grafico mostra lì un vuoto, mai uno 0, e una media, un minimo o un conteggio del passo legge solo i valori reali.

## Esplorare intorno a un grafico

I pulsanti sopra i grafici lavorano sull'intervallo di tempo che state guardando:

| Pulsante | Cosa fa |
| --- | --- |
| **Log** | Apre l'[Esploratore log](/docs/telemetry/logs-explorer) per questo intervallo di tempo e i vostri filtri. |
| **Tracce** | Apre l'[Esploratore tracce](/docs/telemetry/traces-explorer) per questo intervallo di tempo e i vostri filtri. |
| **Indagare** | Apre un pannello laterale con i log, le tracce e le eccezioni di questo intervallo di tempo. |
| **Eventi** | Segna sui grafici gli incidenti e gli avvisi di questo intervallo di tempo. |
| **Compare** | Disegna il periodo precedente su ogni grafico come linea tratteggiata, per vedere che cosa è cambiato. |

Trascinate su un grafico per ingrandire un momento, e fate doppio clic per tornare indietro: vedere [Ingrandire un intervallo di tempo](/docs/telemetry/charts-and-time-ranges).

## Usare ciò che avete rappresentato

- **Azioni → Crea monitor da questa vista** apre un nuovo monitor di metriche con queste query e formule già compilate. Vedere [Monitor metriche](/docs/monitor/metrics-monitor).
- **Azioni → Aggiungi alla dashboard** aggiunge il grafico a una dashboard a vostra scelta. Vi serve il permesso di modificare quella dashboard.
- **Copia link** copia un link esattamente a questa vista: query, formule e intervallo di tempo.
- **Viste salvate** conserva la vista sotto un nome per tutti nel progetto. Il **Visualizzatore** ha le sue viste salvate, per la sua ricerca e i suoi filtri. Le viste salvate funzionano come nell'[Esploratore log](/docs/telemetry/logs-explorer#salvare-una-vista).

## Informazioni sulle metriche

La scheda **Analisi** conta le metriche di un intervallo di tempo: **Metriche attive**, **Servizi che inviano dati** e la media per servizio. Raggruppa le metriche in categorie ed elenca i servizi che le riportano. Quando un intervallo di tempo contiene troppi dati per contarli in una volta, la scheda ne descrive la parte più recente e indica da quando.

## Migliorare le metriche e aggiungere quelle mancanti con l'IA

Ogni ora OneUptime esamina le metriche che i vostri servizi hanno inviato nell'ultima ora alla ricerca di quelle che registrano troppi valori, di istogrammi i cui bucket non sono adatti e di servizi molto usati che non inviano metriche per le loro richieste. Registra ciò che trova come insight IA, con le prove. Poi OneUptime AI analizza ciascuno e apre una pull request per correggerlo quando la correzione è attiva. Non viene mai unito nulla: il vostro team revisiona ogni pull request.

Ogni ora OneUptime legge a fondo fino a 10 delle metriche per cui i vostri servizi hanno inviato almeno 1.000 punti dati, e registra quattro tipi di rilevamento:

| Rilevamento | Quando OneUptime lo registra | La pull request |
| --- | --- | --- |
| **Cardinalità elevata** | Un attributo che il codice imposta su una di queste metriche ha assunto 1.000 o più valori nell'ora, come ID utente o URL completi, così ogni valore è una serie a sé. Oppure 50 o più nomi di metriche di un servizio sono uno stesso nome con un ID diverso al suo interno. | Smette di registrare il valore sulla metrica, o toglie gli ID dai suoi nomi. |
| **Bucket dell'istogramma errati** | Una di queste metriche è un istogramma che ha registrato 1.000 o più valori, e il 90% o più è caduto nel suo bucket più piccolo o sopra il più grande, oppure non ha bucket, così i suoi percentili non si possono distinguere. | Dà all'istogramma bucket adatti ai suoi valori, o ne corregge l'unità. |
| **Metriche mancanti** | Un servizio ha inviato 1.000 o più span nell'ora e non ha mai inviato una metrica. | Aggiunge come metriche il numero di richieste, gli errori e la durata delle sue operazioni più usate. |
| **Metriche delle richieste mancanti** | Un servizio ha inviato 1.000 o più span nell'ora, e anche metriche, ma non ha mai inviato una metrica delle richieste per le richieste HTTP, le chiamate RPC o i messaggi che gestisce, come `http.server.request.duration`. | Aggiunge quelle metriche delle richieste, con la strumentazione OpenTelemetry del suo framework. |

Se più metriche hanno così tanti punti dati, le ore successive proseguono con quelle lette da più tempo, e una metrica non ancora letta viene per prima. Le metriche i cui nomi differiscono solo per un ID sono lette come una sola. **Metriche mancanti** e **Metriche delle richieste mancanti** sono registrate ciascuna per un massimo di tre servizi all'ora, e le ore successive proseguono con gli altri.

Un rilevamento non memorizza mai i valori di un attributo: solo il nome dell'attributo, quanti valori ha assunto e che aspetto hanno.

### Attivarlo

**Metriche → IA → Impostazioni** contiene due interruttori: **Trova problemi nelle metriche e metriche mancanti**, attivo per impostazione predefinita per ogni progetto (di sola lettura; non modifica alcun codice), e **Migliora le metriche e aggiungi quelle mancanti con pull request**, disattivato finché non lo attivi. Con **Abilita IA** disattivato, i problemi nelle vostre metriche vengono ancora trovati, ma OneUptime AI non ne fa nulla. Per aprire pull request, OneUptime AI ha bisogno di un repository collegato in [Codice](/docs/ai/ai-agent): la pagina dice prima cosa manca. Il codice di ogni repository viene modificato sul Runner che il repository sceglie in Codice.

OneUptime AI apre da solo al massimo 5 pull request al giorno (UTC), per tutta la telemetria che corregge, una per rilevamento, e mai più del limite di pull request IA aperte di un repository.

### Regole IA

Senza regole, OneUptime AI analizza subito ogni problema nelle tue metriche e apre una pull request per ciascuno che può correggere mentre la correzione è attiva. Le **Regole IA** in **Altre impostazioni** lo restringono, in tre passaggi:

| Passaggio | Cosa decide |
| --- | --- |
| **Corrispondenza** | Quali servizi: quelli scelti, quelli con determinate etichette o quelli il cui nome corrisponde a un modello. |
| **Indagare** | **Subito**, oppure **Solo se ancora trovato dopo un'attesa**: un problema che scompare durante l'attesa non viene analizzato. |
| **Correzione** | **Non correggere**, **Chiedi prima di correggere** o **Correggi senza chiedere**. Chiedere prima lascia la pull request a una persona: il rilevamento offre **Correggi con l'IA**. |

In **Altri campi** una regola sceglie i repository di codice, i server MCP e il provider LLM che OneUptime AI può usare per essa. Se non se ne sceglie nessuno, può usarli tutti, e il provider LLM predefinito del progetto. Il suo **Contesto IA** contiene [note su ciò a cui corrisponde](/docs/ai/ai-context#le-note-proprie-di-una-regola-ia), che OneUptime AI legge dopo quelle del progetto.

### Vedere cosa ha fatto

- **Metriche → IA → Insight** elenca ciò che OneUptime ha trovato, ogni rilevamento con le sue prove e **Apri in Metriche**, che apre la sua metrica per il suo servizio, dell'ora in cui è stato trovato. Un servizio senza metriche, o senza metriche per le sue richieste, offre invece **Apri in Tracce**: gli span che le sue metriche misurerebbero.
- **Metriche → IA → Attività** elenca ogni indagine e ogni pull request, dalla più recente, con lo stato di ciascuna e ciò che ogni indagine ha trovato. Una pull request dice come sta ora la sua attività in Code: una correzione richiesta di nuovo con Riprova dopo un errore non risulta più non riuscita e mostra la pull request che ha aperto.
- In Codice, l'attività indica che l'ha avviata OneUptime, con un link al suo rilevamento, e la pull request spiega perché è stata aperta.

### Registrare le metriche delle richieste senza modificare il codice

Un rilevamento **Metriche mancanti** o **Metriche delle richieste mancanti** offre **Senza modificare il codice** accanto a **Correggi con l'IA**: l'OpenTelemetry Collector attraverso cui passano le vostre tracce ne registra le metriche delle richieste. **Mostra il passaggio del collector** mostra le righe da aggiungere, `spanmetrics` come exporter della pipeline delle tracce e come receiver della pipeline delle metriche:

```yaml title="otel-collector-config.yaml"
connectors:
  spanmetrics:
    histogram:
      unit: s
    aggregation_temporality: AGGREGATION_TEMPORALITY_DELTA

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp, spanmetrics]
    metrics:
      receivers: [otlp, spanmetrics]
      processors: [batch]
      exporters: [otlphttp]
```

Riavviate il collector. Ogni servizio le cui tracce lo attraversano invia allora `traces.span.metrics.calls` e `traces.span.metrics.duration` (in secondi) per ogni operazione, tipo di span e stato, e OneUptime non trova più il problema: risolvete quindi il rilevamento. Il connettore conta ogni span che il collector riceve, anche quelli che un campionatore scarta in seguito. Un servizio che invia direttamente a OneUptime ha prima bisogno di un collector davanti: vedete [Inviare tramite un OpenTelemetry Collector](/docs/telemetry/open-telemetry#inviare-tramite-un-opentelemetry-collector).

## Che cosa succede alle metriche quando arrivano

**Metriche → Impostazioni → Regole pipeline** modifica le metriche quando arrivano, prima che vengano memorizzate. Le regole vengono eseguite nell'ordine dell'elenco, che cambiate trascinandole; una regola per un servizio viene eseguita prima delle regole per tutti i servizi.

| Tipo di regola | Cosa fa |
| --- | --- |
| Filtro (allowlist) | Conserva solo i punti dati che corrispondono e scarta il resto. |
| Scarta | Scarta i punti dati che corrispondono. |
| Rinomina metrica | Rinomina la metrica. |
| Rinomina attributo | Rinomina la chiave di un attributo sui punti dati che corrispondono. |
| Aggiungi attributo | Aggiunge un attributo ai punti dati che corrispondono. |
| Rimuovi attributo | Rimuove un attributo, ad esempio uno con troppi valori per essere utile. |
| Oscura attributo | Sostituisce il valore di un attributo con un segnaposto. |
| Campione | Conserva una percentuale dei punti dati che corrispondono. |

Una regola agisce su ogni punto dati, o solo su quelli che corrispondono ai suoi filtri. Un filtro confronta il nome della metrica o un attributo con un valore o un'espressione regolare, oppure chiede con **Corrisponde al tipo di pattern** se contiene un indirizzo email, un numero di carta di credito, un numero di previdenza sociale, un numero di telefono, un indirizzo IP, un codice postale o una coordinata, trovato come lo trova una regola di pulizia di log o di tracce di quel **Tipo di pattern**, sotto la chiave dell'attributo: un numero di telefono nazionale da solo sotto `user.phone` è uno di questi, e così anche un codice ZIP statunitense da solo sotto `address.zip`. Un attributo che contiene una lista o una mappa viene letto come il testo JSON in cui è salvato, sia da **Corrisponde al tipo di pattern** sia da un'espressione regolare, quindi un numero di telefono inviato come numero in `[{"system": "phone", "value": 2012345678}]` è uno di questi. La regola **Oscura attributo** che [Sicurezza dei dati](/docs/data-security/telemetry) crea per un indirizzo IP, un indirizzo email, un numero di carta, un numero di telefono, un numero di previdenza sociale, un codice postale o una posizione precisa in un attributo lo usa. Una regola di tipo Scarta, Rimuovi attributo o Oscura attributo, che nasconde dati, applica anche la sua espressione regolare a un valore letto come lo legge Sicurezza dei dati: con le sue sequenze di escape percentuali decodificate, come un modulo scrive la query string di un URL, con un segno più per ogni spazio, con le cifre di ogni scrittura lette come cifre ASCII, con i segni e i separatori a larghezza piena di un numero e gli altri tipi di trattino tra le sue cifre letti come caratteri ASCII, e con le lettere a larghezza piena lette come caratteri ASCII. Le altre regole confrontano il valore così come è scritto.

**Metriche → Impostazioni → Regole di registrazione** calcola ogni minuto nuove metriche a partire da altre metriche. Vedere [Regole di registrazione dei log](/docs/telemetry/log-recording-rules) per come funzionano le regole di registrazione. Una regola legge un istogramma, un istogramma esponenziale o un summary in base alle sue misurazioni, come fa un grafico della stessa metrica: **Conteggio** è quante sono state, **Media** è la loro somma divisa per il loro numero, e **Minimo** e **Massimo** sono la più piccola e la più grande, per quanto i punti dati le indicano. Una regola creata tramite l'API può registrare anche un percentile, `P50`, `P75`, `P90`, `P95` o `P99`, che viene calcolato dai bucket o dai quantili di un summary.

## Risoluzione dei problemi

:::details Il grafico di un contatore sale soltanto
È un contatore cumulativo. Attivate **Converti in tasso al secondo** nelle **Impostazioni di visualizzazione** della query.
:::

:::details L'elenco dice che non sono state trovate metriche
Svuotate prima la ricerca e i chip di filtro. Se l'elenco resta vuoto, nessuna metrica ha ancora raggiunto OneUptime: confrontate la vostra configurazione con la **Guida alla configurazione**.
:::

:::details Mancano le metriche di un servizio
Filtrate il **Visualizzatore** per quel **Servizio** e ampliate l'intervallo di tempo. Se mancano ancora, l'ambito del vostro ruolo potrebbe escludere quel servizio: vedere [Telemetria](/docs/permissions/index#telemetria).
:::

## Passaggi successivi

:::cards
- [Monitor metriche](/docs/monitor/metrics-monitor): Ricevere un avviso quando una metrica supera una soglia.
- [Creare una dashboard](/docs/dashboards/authoring): Mettere i vostri grafici uno accanto all'altro.
- [Sintassi di ricerca](/docs/telemetry/search-syntax): Ogni filtro che la casella di ricerca comprende.
:::
