# Monitor Docker Swarm

Un monitor Docker Swarm sorveglia i container dietro i task di servizio di un cluster Swarm e vi avvisa quando un task si riavvia, si surriscalda o esaurisce la memoria. Legge le metriche dei container inviate dall'agente Docker Swarm di OneUptime, quindi niente viene sondato dall'esterno: installate l'agente, poi create il monitor da un modello o dalla vostra query.

Dalla versione 0.161.3 dei suoi file, l'agente invia anche ogni minuto lo stato dello swarm stesso, così un monitor può sorvegliare i nodi e i servizi stessi: un nodo che non è pronto, o un servizio che esegue meno repliche di quante ne vuole.

:::cards
- [Creare il monitor](#creare-un-monitor-docker-swarm): Sei passaggi nella dashboard.
- [Modelli](#modelli-di-avviso-pronti): Sette avvisi pronti, un incidente per nodo, servizio o task.
- [Metriche](#metriche-raccolte): Le metriche dei container su cui potete avvisare.
- [Filtri](#impostazioni-del-monitor): Restringere un monitor a un servizio, un task o un'immagine.
:::

## Come funziona

L'agente Docker Swarm di OneUptime viene eseguito su un nodo manager. Il suo collector legge le statistiche dei container dal demone Docker di quel nodo ogni 30 secondi, contrassegna ogni lotto con il nome del cluster, `docker.swarm.cluster.name`, e le metriche di ogni task con il suo servizio e il suo nodo. Un piccolo lettore dell'inventario al suo fianco legge i nodi, i servizi e i task del cluster dall'API di Swarm ogni 5 minuti. I primi dati registrano il cluster in OneUptime.

Ogni minuto il lettore dell'inventario legge anche dal manager se ogni nodo è pronto e quante repliche ogni servizio vuole ed esegue, e le invia come metriche. È così che **Node Not Ready** e **Service Replicas Mismatch** vengono a sapere di un nodo o di un servizio in difficoltà entro un minuto o due, non cinque.

Il collector vede solo i container del nodo su cui gira. Per avere metriche da ogni nodo, eseguite il collector su ogni nodo con lo stesso `DOCKER_SWARM_CLUSTER_NAME`.

Un monitor Docker Swarm è legato a un cluster. Ogni minuto esegue la sua query sulle metriche dei container di quel cluster e confronta il risultato con i suoi criteri.

```mermaid title="Da un cluster Swarm all'incidente"
flowchart TB
    subgraph cluster["Il vostro cluster Swarm"]
        direction LR
        manager["Agente su<br/>un manager"]
        others["Collector sugli<br/>altri nodi"]
    end
    manager -->|"metriche e<br/>inventario"| oneuptime["OneUptime"]
    others -->|"metriche"| oneuptime
    oneuptime -->|"primi dati"| registered["Cluster registrato"]
    oneuptime --> monitor["Monitor<br/>Docker Swarm"]
    monitor -->|"ogni minuto"| criteria{"Criteri<br/>soddisfatti?"}
    criteria -->|"sì"| incident["Incidente o avviso"]
    criteria -->|"no"| online["Monitor online"]
```

## Prima di iniziare

- **Installate l'agente Docker Swarm** su un nodo manager. La [guida all'agente Docker Swarm](/docs/telemetry/docker-swarm) spiega come installarlo e aggiornarlo, e come eseguire il collector sugli altri nodi.
- **Verificate che il cluster sia registrato.** Compare in **Prodotti → Infrastruttura → Docker Swarm → Tutti i cluster**, con il nome del `DOCKER_SWARM_CLUSTER_NAME` dell'agente, appena arrivano i suoi primi dati.

## Creare un monitor Docker Swarm

:::steps
### Iniziare un nuovo monitor

Andate in **Monitor** e fate clic su **Crea monitor**.

### Scegliere Docker Swarm

In **Tipo di monitor**, fate clic su **Altri tipi di monitor** e scegliete **Docker Swarm** in **Infrastruttura**, oppure digitate `swarm` nella casella di ricerca. Inserite un **Nome** – viene usato nei titoli di incidenti e avvisi – e fate clic su **Avanti**.

### Scegliere il cluster

In **Docker Swarm Monitor Configuration**, scegliete il cluster da **Cluster Docker Swarm**. Ogni cluster che ha inviato dati è nell'elenco. Una volta scelto, una riga sotto il campo dice se arrivano dati. **Aggiungi cluster Docker Swarm** apre i passi di configurazione con le vostre chiavi già inserite, che attendono i primi dati.

### Scegliere cosa sorvegliare

Un nuovo monitor parte da **Cluster Stopped Reporting**, in **Su cosa avvisare**. Per controllare altro:

- **Cambia** – scegliete un altro [modello](#modelli-di-avviso-pronti). Imposta la metrica, l'aggregazione, l'intervallo di tempo e le soglie, e sostituisce i criteri più sotto con i propri. Potete comunque cambiare l'**Intervallo di tempo**.
- **Custom Metric** (in **Altri campi**) – scegliete una metrica da **Docker Swarm Metric**, poi impostate **Aggregazione** e **Intervallo di tempo**. I [filtri](#impostazioni-del-monitor) la restringono ad alcuni task.
- **Avanzato** (in **Altri campi**) – costruite voi query e formule in **Seleziona metriche**. Usate **Raggruppa per** `resource.container.name` per giudicare ogni task separatamente.

### Rivedere i criteri

Aprite ogni criterio in **Criteri** e verificatene **Metrica**, **Aggregazione**, **Condizione** e **Soglia**. Un modello li compila. Con **Custom Metric** o **Avanzato**, il monitor parte con i [criteri predefiniti](#criteri-predefiniti), che notano solo una metrica che non invia dati, quindi impostate la vostra soglia.

### Creare il monitor

Fate clic su **Crea monitor**. OneUptime apre la pagina del monitor e lo valuta ogni minuto. Gli incidenti e gli avvisi che genera compaiono anche nelle pagine **Incidenti** e **Avvisi** del cluster.
:::

> [!TIP]
> Per configurare più modelli alla volta, aprite il cluster da **Prodotti → Infrastruttura → Docker Swarm** e andate in **Raccomandazioni**. Scegliete i modelli che volete, scegliete chi viene avvisato, e OneUptime crea un monitor per modello.

## Impostazioni del monitor

| Campo | Scheda | Cosa fa |
| --- | --- | --- |
| **Cluster Docker Swarm** | Tutte | Obbligatorio. Limita ogni query a `resource.docker.swarm.cluster.name`. Le metriche di un task portano `container.runtime=docker` come quelle di un host Docker, e l'agente non appone mai `host.name`, quindi il monitor non filtra su nessuno dei due. |
| **Nome del servizio** | Custom Metric, Avanzato | Facoltativo. Corrispondenza esatta su `resource.docker.swarm.service.name`, il servizio come lo chiama `docker service ls`, per esempio `web` (`<stack>_web` in uno stack). |
| **Nome del nodo** | Custom Metric, Avanzato | Facoltativo. Corrispondenza esatta su `resource.docker.swarm.node.name`, l'hostname del nodo come lo mostra `docker node ls`, per esempio `swarm-node-1`. L'agente su quel nodo lo appone a partire da `DOCKER_SWARM_NODE_NAME`. |
| **Nome del container** | Custom Metric, Avanzato | Facoltativo. Corrispondenza esatta su `resource.container.name`. Il container di un task si chiama `<service>.<slot>.<taskid>`, per esempio `web.1.abc123`. |
| **Immagine del container** | Custom Metric, Avanzato | Facoltativo. Corrisponde a `resource.container.image.name` con o senza il digest che Swarm fissa all'immagine: `nginx:latest` corrisponde anche a `nginx:latest@sha256:…`, un digest che digitate viene ignorato, e un nome senza tag significa `:latest`. |
| **Docker Swarm Metric** | Custom Metric | Una metrica del [catalogo](#metriche-raccolte). |
| **Aggregazione** | Custom Metric | Come vengono combinati i campioni: **Media**, **Massimo**, **Minimo**, **Somma** o **Conteggio**. Parte dall'aggregazione abituale della metrica. |
| **Intervallo di tempo** | Tutte | La finestra mobile che la query legge, da **Past 1 Minute** a **Past 365 Days**. Un nuovo monitor parte da **Past 1 Minute**; i modelli impostano la propria. |
| **Seleziona metriche** | Avanzato | Il costruttore di query: **Metrica**, **Aggrega per**, **Filtra per attributi**, **Raggruppa per**, più **Aggiungi metrica** e **Aggiungi formula** per combinare le query. |

> [!NOTE]
> **Nome del servizio** e **Nome del nodo** richiedono i file dell'agente dalla versione 0.161.2 in poi: quelli più vecchi non inviano né il servizio né il nodo. [Aggiornate l'agente](/docs/telemetry/docker-swarm#aggiornare-lagent) su ogni nodo su cui gira.

## Modelli di avviso pronti

L'elenco **Su cosa avvisare** offre sette modelli. Ciascuno costruisce un monitor completo: una query, un criterio che scatta e uno che ripristina. **Node Not Ready** raggruppa la sua query per nodo, `resource.docker.swarm.node.name`, **Service Replicas Mismatch** per servizio, `resource.docker.swarm.service.name`, e i modelli dei task per `resource.container.name`, così ogni nodo, servizio o task viene giudicato a sé e riceve il proprio incidente e il proprio avviso, la cui causa principale elenca quelli coinvolti e i loro valori. Le soglie sono punti di partenza che potete modificare.

I modelli dei task leggono inoltre solo i task di Swarm: un container avviato in un altro modo su un nodo, compreso quello dell'agente stesso, viene escluso. Una query **Custom Metric** o **Avanzato** legge ogni container segnalato dall'agente; il filtro **Nome del servizio** la restringe ai task di un servizio.

Salvo diversa indicazione nella tabella, un criterio scatta solo quando la condizione vale per ogni minuto della sua finestra, e si ripristina il 10% oltre la soglia, così un valore che oscila sul limite non cambia stato di continuo.

| Modello | Gravità | Sorveglia | Scatta quando | Si ripristina quando |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Critico | `container.memory.percent`, Count su tutti i container del cluster, ultimi 10 minuti | Nessun dato per tutta la finestra | I dati tornano ad arrivare |
| Node Not Ready | Critico | `docker.swarm.node.ready`, Min per `resource.docker.swarm.node.name`, ultimi 5 minuti | Sotto 1 | A 1 |
| Service Replicas Mismatch | Avviso | `docker.swarm.service.replicas.desired` − `docker.swarm.service.replicas.running` (entrambe Avg) per `resource.docker.swarm.service.name`, ultimi 15 minuti | Sopra 0 | A 0 o meno |
| Task Down (Low Uptime) | Critico | `container.uptime`, Min per task, ultimo 1 minuto | Un valore qualsiasi è sotto i 60 secondi | Ogni valore è a 66 secondi o più |
| High Task CPU Usage | Avviso | `container.cpu.utilization`, Avg per task, ultimi 5 minuti | Sopra 80 (% di un core) | A 72 o meno |
| High Task Memory Usage | Avviso | `container.memory.percent`, Avg per task, ultimi 5 minuti | Sopra l'85% | Al 76,5% o meno |
| High Task Process Count | Avviso | `container.pids.count`, Max per task, ultimi 5 minuti | Sopra 2000 | A 1800 o meno |

**Gravità** è l'etichetta che mostra il selettore. L'incidente e l'avviso creati da un modello partono dalla gravità di incidente e di avviso più alta del vostro progetto; cambiatele nei criteri.

> [!NOTE]
> **Cluster Stopped Reporting** scatta quando dal cluster non arriva nulla per dieci minuti: i nodi che eseguono l'agente sono giù, oppure l'agente si è fermato, ha perso la connessione a OneUptime o si è visto revocare il token. Si risolve quando i dati tornano ad arrivare. Quando i dati smettono di arrivare, gli altri modelli non hanno nulla da confrontare e mantengono il loro ultimo stato, quindi è questo il modello che ve lo segnala. Un nodo senza task continua comunque a inviare dati, perché l'agente gira come container e invia i propri.

> [!NOTE]
> **Task Down (Low Uptime)** scatta su un singolo campione recente perché un riavvio è un evento, non un livello. Swarm assegna a un task sostitutivo un nuovo container, e quindi una nuova serie, ed è per questo che il modello cerca un uptime inferiore a un minuto invece di uno 0. Anche un deploy o uno scale-up lo fanno scattare, e si risolve quando i nuovi task superano un minuto di uptime. Un task che muore e non viene sostituito non invia nulla, quindi non viene rilevato.

> [!NOTE]
> **Node Not Ready** e **Service Replicas Mismatch** leggono le serie che il lettore dell'inventario dell'agente invia da un manager, dalla versione 0.161.3 dei suoi file in poi. Un agente più vecchio non ne invia nessuna, quindi entrambi i modelli non hanno nulla da leggere e non scattano mai: [aggiornate l'agente](/docs/telemetry/docker-swarm#aggiornare-lagent); un segno accanto alla sua versione nella panoramica del cluster indica quando è indietro. Service Replicas Mismatch attende quindici minuti, così un aggiornamento progressivo, che sostituisce i task di un servizio pochi alla volta, non fa scattare avvisi. Un servizio di tipo job esegue i suoi task fino alla fine, non ha repliche che possano mancare e viene escluso.

## Metriche raccolte

Il collector dell'agente usa il receiver OpenTelemetry `docker_stats`, quindi le metriche sono le metriche standard dei container, una serie per container di task. Non esistono metriche `docker_swarm_*`: nodi, servizi e task vengono tracciati come inventario, nelle pagine **Servizi**, **Attività**, **Nodi** e correlate del cluster.

Accanto a esse, dalla versione 0.161.3 dei suoi file, il lettore dell'inventario dell'agente invia ogni minuto lo stato dello swarm stesso: le tre metriche sotto [Swarm](#swarm).

### CPU

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `container.cpu.utilization` | % | CPU usata dal container di un task in ogni intervallo di 30 secondi, dove il 100% è un core di CPU intero. |

### Memoria

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `container.memory.usage.total` | bytes | Memoria usata dal container di un task. |
| `container.memory.percent` | % | Memoria usata come percentuale del limite del container, o della memoria totale del nodo quando il servizio non imposta un limite. |

### Rete

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `container.network.io.usage.rx_bytes` | bytes | Byte ricevuti dal container di un task. Un contatore sull'intera vita. |
| `container.network.io.usage.tx_bytes` | bytes | Byte inviati dal container di un task. Un contatore sull'intera vita. |

### Container

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `container.pids.count` | count | Task nel container di un task: il controller pids del cgroup conta i thread oltre ai processi. Un aumento improvviso può indicare una fork bomb o una perdita di thread. |
| `container.uptime` | secondi | Da quanto tempo è in esecuzione il container di un task. Un task ripianificato o riavviato avvia un nuovo container da 0. |

Ogni serie porta l'identità del container come attributi di risorsa: `resource.container.name` (`<service>.<slot>.<taskid>`), `resource.container.image.name`, `resource.docker.swarm.service.name`, `resource.docker.swarm.node.id`, `resource.docker.swarm.node.name` (quando l'agente conosce il nome del nodo) e `resource.docker.swarm.cluster.name`.

### Swarm

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `docker.swarm.node.ready` | — | Se un nodo è pronto, come lo vedono i manager: 1 finché lo è, 0 finché è inattivo, disconnesso o sconosciuto. Una serie per nodo. |
| `docker.swarm.service.replicas.desired` | count | I task che un servizio replicato o globale vuole in esecuzione: le sue repliche, o per un servizio globale i nodi su cui deve girare. Una serie per servizio. |
| `docker.swarm.service.replicas.running` | count | I task del servizio che sono in esecuzione. Sotto il numero voluto, al servizio mancano repliche. |

La serie di un nodo porta `resource.docker.swarm.node.name`, `resource.docker.swarm.node.id` e `resource.docker.swarm.node.role`; quella di un servizio porta `resource.docker.swarm.service.name`, `resource.docker.swarm.service.mode` e, in uno stack, `resource.docker.swarm.stack.namespace`. Entrambe portano `resource.docker.swarm.cluster.name`.

## Criteri di monitoraggio

Un criterio confronta una delle query o formule del monitor con una soglia. I criteri di un monitor Docker Swarm non hanno un **Tipo di filtro**: ogni regola controlla il valore della metrica, con questi campi.

| Campo | Cosa fa |
| --- | --- |
| **Metrica** | La query o la formula da controllare, tramite il suo nome di variabile. |
| **Aggregazione** | Come i valori della finestra diventano un'unica risposta: **Media**, **Somma**, **Valore massimo**, **Valore minimo**, **Tutti i valori** (ogni valore deve corrispondere, su tutta la finestra) o **Qualsiasi valore** (ne basta uno). |
| **Condizione** | **Maggiore di**, **Minore di**, **Maggiore o uguale a**, **Minore o uguale a**, **Uguale a** o **Diverso da**, oppure una condizione di anomalia: **Anomalmente alto**, **Anomalmente basso** o **Anomalo**. **Nessun dato** è vera quando la query non ha restituito nulla nella finestra, **Dati presenti** quando ha restituito qualcosa. **Previsto sopra** e **Previsto sotto** corrispondono quando la tendenza della metrica nella finestra avrà superato la soglia alla fine di **Orizzonte**. |
| **Soglia** | Il valore con cui confrontare. Accanto c'è un elenco di unità quando la metrica ha un'unità. Non viene mostrato per le condizioni di anomalia. |
| **Sensibilità** | Solo condizioni di anomalia. **Bassa** (4σ), **Media** (3σ, il predefinito) o **Alta** (2σ). |
| **Finestra di riferimento** | Solo condizioni di anomalia. 14 giorni (il predefinito), 28, 60 o 90 giorni di storico. |
| **Se nessun dato** | In **Altri campi**. Cosa succede quando la finestra non ha campioni: **Ignore** (predefinito), **Treat As Zero** o **Trigger**. |

Le condizioni di anomalia confrontano ogni valore con la stessa ora della settimana nella baseline. Restano in uno stato «Learning», e non generano nulla, finché la finestra di riferimento non contiene abbastanza storico. Questo monitor filtra le sue query per attributi, quindi ogni query, e ogni serie di una query raggruppata, viene confrontata con il proprio storico, fin dove vengono conservate le vostre metriche. Se sono meno di due settimane, una somma, un conteggio o una query su un istogramma resta per sempre in quello stato, e tutto il resto viene confrontato con tutte le serie della metrica. Un percentile di un istogramma resta sempre in quello stato.

Ogni criterio indica anche cosa fare quando corrisponde: cambiare lo stato del monitor, creare un avviso o dichiarare un incidente. I criteri vengono controllati dall'alto verso il basso, e decide il primo che corrisponde.

### Criteri predefiniti

Un monitor che non create da un modello parte con due criteri:

| Ordine | Criterio | Corrisponde quando | Poi |
| --- | --- | --- | --- |
| 1 | Verifica se _nome del monitor_ è offline | La prima query non ha dati per l'intera finestra | Segna il monitor come **Offline** e dichiara l'incidente «_nome del monitor_ è offline», che si risolve da solo quando il monitor si riprende. |
| 2 | Verifica se _nome del monitor_ è online | La prima query ha dati | Segna il monitor come **Operativo**. |

> [!IMPORTANT]
> Un valore di `0` è un dato: una metrica che spesso vale zero, come i riavvii o gli errori, non porta il monitor offline. Per ricevere un avviso su un valore, parti da un modello o aggiungi un criterio con una soglia. Quando non arriva alcun dato e nessun criterio corrisponde, il monitor mantiene il suo stato e gli incidenti aperti restano aperti: il silenzio non è un ripristino. Lo stesso vale per una risorsa che diventa silenziosa mentre altre inviano dati, finché non ne invia di nuovo, viene archiviata o è rimasta silenziosa per 24 ore. Il tempo in cui OneUptime stesso non riceveva dati non conta mai come assenza di dati: un controllo la cui finestra lo contiene attende, come spiega [Quando OneUptime non riceve dati](/docs/monitor/when-oneuptime-is-not-receiving).

## Risoluzione dei problemi

:::details Il cluster non è nell'elenco Docker Swarm Cluster
I cluster si registrano da soli a partire dai dati dell'agente. Verificate che l'agente sia in esecuzione su un nodo manager, che `DOCKER_SWARM_CLUSTER_NAME` sia impostato e che il cluster compaia in **Prodotti → Infrastruttura → Docker Swarm → Tutti i cluster**. La [guida all'agente Docker Swarm](/docs/telemetry/docker-swarm) contiene i controlli da eseguire sul nodo.
:::

:::details Solo alcuni task hanno metriche
Il collector legge il demone Docker del nodo su cui gira, quindi vede solo i task di quel nodo. Eseguite il collector su ogni nodo con lo stesso `DOCKER_SWARM_CLUSTER_NAME`.
:::

:::details Un monitor filtrato per servizio o per nodo non trova dati
**Nome del servizio** e **Nome del nodo** corrispondono a `resource.docker.swarm.service.name` e `resource.docker.swarm.node.name`, che l'agente invia dalla versione 0.161.2 dei suoi file in poi: [aggiornatelo](/docs/telemetry/docker-swarm#aggiornare-lagent). Il nome del nodo viene da `DOCKER_SWARM_NODE_NAME` nel `.env` di ogni nodo, che lo script di installazione scrive; su un nodo configurato in un altro modo, aggiungetelo lì.
:::

:::details Tutti i task appaiono come un'unica serie
Raggruppate per l'attributo di risorsa, `resource.container.name`, come fanno i modelli. Il semplice `container.name` non corrisponde a nulla, quindi tutti i task confluiscono in un'unica serie con il nome vuoto.
:::

:::details Node Not Ready o Service Replicas Mismatch non scatta mai
Entrambi leggono le serie che il lettore dell'inventario dell'agente invia dalla versione 0.161.3 dei suoi file in poi, e solo da un manager: [aggiornate l'agente](/docs/telemetry/docker-swarm#aggiornare-lagent) e verificate che il lettore dell'inventario giri su un manager (`docker node ls` deve riuscire lì). La pagina **Metriche** del cluster mostra se arriva `docker.swarm.node.ready`.
:::

## Passaggi successivi

:::cards
- [Agent Docker Swarm](/docs/telemetry/docker-swarm): Installare e aggiornare l'agente che questo monitor legge.
- [Monitor Docker](/docs/monitor/docker-monitor): Sorvegliare i container di un singolo host Docker.
- [Panoramica degli incidenti](/docs/incidents/index): Cosa succede dopo che un criterio ha dichiarato un incidente.
- [Pianificazioni di reperibilità](/docs/on-call/schedules): Decidere chi viene avvisato quando un task si guasta.
:::
