# Monitor Kubernetes

Un monitor Kubernetes avvisa sulle metriche che l'agente Kubernetes di OneUptime invia da un cluster: nodi, pod, container, carichi di lavoro, autoscaler e piano di controllo. Partite da un modello di avviso pronto, scegliete una singola metrica o scrivete la vostra query, quindi impostate la soglia che apre un avviso o un incidente.

:::cards
- [Installare l'agente](/docs/monitor/kubernetes-agent): Un solo comando Helm porta il cluster in OneUptime.
- [Creare il monitor](#creare-un-monitor-kubernetes): Scegliere il cluster, poi un modello, una metrica o una query.
- [Modelli di avviso](#modelli-di-avviso-pronti): Ventisei avvisi pronti, da un cluster silenzioso a etcd.
- [Criteri](#criteri-di-monitoraggio): Soglie statiche e rilevamento delle anomalie.
:::

## Come funziona

L'agente invia le metriche del cluster a OneUptime tramite OTLP, ciascuna contrassegnata con il nome del cluster (`k8s.cluster.name`, il `clusterName` del chart). I primi dati con un nome nuovo registrano il cluster in **Kubernetes**, e da quel momento il cluster può essere scelto in un monitor Kubernetes. Ogni minuto il monitor interroga quelle metriche sul suo **Intervallo di tempo**, le aggrega e confronta il risultato con i suoi criteri.

```mermaid title="Dalle metriche del cluster all'incidente"
flowchart TB
    agent["Agente Kubernetes"] -->|"Metriche OTLP"| metrics["Metriche del cluster"]
    metrics --> monitor["Monitor Kubernetes"]
    monitor -->|"Criteri soddisfatti"| incident["Avviso o incidente"]
```

## Prima di iniziare

- L'agente Kubernetes di OneUptime in esecuzione nel cluster. Vedete [Agente Kubernetes (installazione Helm)](/docs/monitor/kubernetes-agent); il cluster compare in **Kubernetes** pochi minuti dopo l'installazione.
- Per i modelli del piano di controllo (**etcd No Leader**, **API Server Request Saturation**, **Scheduler Backlog**): la raccolta del piano di controllo da parte dell'agente, `controlPlane.enabled`, che legge l'API server fin da subito; etcd e lo scheduler hanno anche bisogno dei loro endpoint (si veda [Attivare il monitoraggio del piano di controllo](/docs/telemetry/kubernetes-agent#attivare-il-monitoraggio-del-piano-di-controllo)). I cluster gestiti (EKS, GKE, AKS) non espongono questi endpoint, quindi lì quei monitor non ricevono mai dati.
- Per i modelli dei costi (**Cluster Daily Cost Over Budget**, **Namespace Daily Cost Over Budget**, **High Idle Spend**): il monitoraggio dei costi dell'agente, che resta disattivato finché non lo attivi con `--set cost.enabled=true` (si veda [Osservabilità dei costi di Kubernetes](/docs/telemetry/kubernetes-cost)).

## Creare un monitor Kubernetes

:::steps
### Iniziare un nuovo monitor

Andate in **Monitor** e fate clic su **Crea monitor**. In **Altri tipi di monitor**, scegliete **Kubernetes**, oppure digitate `k8s` nella casella di ricerca.

### Scegliere il cluster

Selezionatelo in **Cluster Kubernetes**. L'elenco contiene ogni cluster da cui l'agente ha inviato dati. Una volta scelto, una riga sotto il campo dice se arrivano dati. **Aggiungi cluster Kubernetes** apre i passi di configurazione con le vostre chiavi già inserite, che attendono i primi dati.

### Scegliere cosa sorvegliare

Un nuovo monitor parte da **Cluster Stopped Reporting**, in **Su cosa avvisare**; **Cambia** sceglie un altro modello. **Custom Metric** e **Avanzato** sono in **Altri campi**:

| Dove | Cosa scegliete |
| --- | --- |
| **Su cosa avvisare** | Un [modello di avviso pronto](#modelli-di-avviso-pronti). Compila la metrica, l'ambito, l'intervallo di tempo e i criteri; potete comunque cambiare l'**Intervallo di tempo**. |
| **Custom Metric** | Una metrica del [catalogo delle metriche](#catalogo-delle-metriche), poi il suo **Ambito della risorsa**, i filtri, l'**Aggregazione** (Media, Massimo, Minimo, Somma o Conteggio) e l'**Intervallo di tempo**. |
| **Avanzato** | L'**Ambito della risorsa**, i filtri e l'**Intervallo di tempo**, più le vostre query di metriche e formule in **Seleziona metriche**, con un grafico in tempo reale del risultato. |

### Impostare i criteri

Impostate quando il monitor cambia stato e quando apre un avviso o un incidente: vedete [Criteri di monitoraggio](#criteri-di-monitoraggio). Un modello li ha già compilati: rivedete soglie, gravità e policy di reperibilità.

### Salvare il monitor

Completate il modulo e salvate. Il monitor compare in **Monitor**, e il suo stato segue i vostri criteri dalla prima valutazione.
:::

## Opzioni di configurazione

### Ambito della risorsa e filtri

**Ambito della risorsa** imposta il livello a cui viene valutata la metrica e decide quali filtri mostra il modulo. Ogni filtro è facoltativo.

| Ambito | Sorveglia | Filtri |
| --- | --- | --- |
| Cluster | L'intero cluster | — |
| Namespace | Le risorse di un namespace | **Namespace** |
| Carico di lavoro | Un deployment, statefulset, daemonset, job o cronjob | **Namespace**, **Tipo di carico di lavoro**, **Nome del carico di lavoro** |
| Nodo | Un nodo del cluster | **Nome del nodo** |
| Pod | Un pod | **Namespace**, **Nome del pod** |

Le metriche di un container e di un pod portano i nomi dei carichi di lavoro a cui appartiene il pod (il pod di un Deployment porta il nome del Deployment e quello del suo ReplicaSet), quindi l'ambito Carico di lavoro sorveglia i container e i pod di quel carico di lavoro. Le metriche proprie di un carico di lavoro, come i pod falliti di un Job, portano solo il nome del proprio carico di lavoro: limitatele al tipo di quel carico di lavoro.

### Intervallo di tempo

**Intervallo di tempo** è la finestra coperta dalla query della metrica a ogni valutazione del monitor, da **Past 1 Minute** a **Past 365 Days**. Le finestre brevi (da 1 a 15 minuti) sono adatte agli avvisi; quelle più lunghe smussano le metriche rumorose.

### Query di metriche e formule

Nella scheda **Avanzato**, ogni query indica una metrica, come vengono aggregati i suoi valori e filtri di attributi facoltativi. Una **formula** combina le query con l'aritmetica: i modelli di utilizzo dei nodi, per esempio, dividono l'utilizzo per la capacità allocabile.

## Catalogo delle metriche

La scheda **Custom Metric** offre queste metriche, raggruppate per tipo di risorsa:

| Categoria | Metriche |
| --- | --- |
| Pod | Consumo CPU del Pod, Utilizzo memoria del Pod, Fase del Pod (codice), Utilizzo del file system del Pod, Capacità del volume, Spazio libero del volume, Utilizzo del limite di memoria del Pod, Utilizzo del limite CPU del Pod, I/O di rete del Pod (cumulativo, entrambe le direzioni) |
| Nodo | Consumo CPU del nodo, CPU allocabile del nodo, Utilizzo della memoria del nodo, Working set della memoria del nodo, Utilizzo del filesystem del nodo, Memoria allocabile del nodo, Condizione Ready del nodo, Condizione MemoryPressure del nodo, Condizione DiskPressure del nodo, Condizione PIDPressure del nodo, File system disponibile del nodo, Capacità del file system del nodo |
| Container | Riavvii del container, Riavvii del container (aumento), Limite CPU del container, Richiesta CPU del container, Limite di memoria del container, Richiesta di memoria del container, Container pronto, File system disponibile del container, Capacità del file system del container |
| Carico di lavoro | Repliche disponibili del Deployment, Repliche desiderate del Deployment, Nodi desiderati del DaemonSet, Nodi pianificati in modo errato del DaemonSet, Nodi pronti del DaemonSet, Repliche desiderate dello StatefulSet, Repliche pronte dello StatefulSet, Pod non riusciti del Job, Pod non riusciti del Job (aumento), Pod riusciti del Job |
| HPA | Repliche attuali dell'HPA, Repliche desiderate dell'HPA, Repliche massime dell'HPA, Repliche minime dell'HPA |
| Piano di controllo | etcd ha un leader, Richieste in corso del server API, Pod in attesa dello scheduler |
| Costo | Costo del cluster, Costo inutilizzato, Costo del carico di lavoro, Efficienza dei costi del carico di lavoro |

> [!NOTE]
> **Consumo CPU del Pod** e **Consumo CPU del nodo** sono espresse in core, non in percentuale: `0.18` equivale a 0,18 di un core. **Fase del Pod (codice)** è un codice (1 Pending, 2 Running, 3 Succeeded, 4 Failed, 5 Unknown): aggregatelo con Massimo o Minimo, mai con Somma. Le metriche del piano di controllo arrivano solo quando la raccolta del piano di controllo da parte dell'agente è attiva. **Condizione Ready del nodo** vale 1 con Ready, 0 con NotReady e -1 con Unknown, ciò che segnala un nodo caduto: avvisa sotto 1. **Riavvii del container** è il contatore progressivo dei riavvii del container; **Riavvii del container (aumento)** è ciò che l'agente invia con ogni campione: i riavvii dal suo campione precedente del container, quindi la sua somma su una finestra dà i riavvii avvenuti in essa. Porta ciò che porta **Riavvii del container**, compresi i nomi dei carichi di lavoro del pod del container, ma non l'ID del container, che cambia a ogni riavvio. **Pod non riusciti del Job** è il contatore progressivo dei pod falliti di un Job; **Pod non riusciti del Job (aumento)** è ciò che l'agente invia con ogni campione: i pod del Job falliti dal suo campione precedente del Job, quindi la sua somma su una finestra dà i fallimenti avvenuti in essa. Porta ciò che porta **Pod non riusciti del Job**: il nome e il namespace del Job.

## Criteri di monitoraggio

### Cosa viene valutato

Questi monitor valutano sempre il **Valore della metrica**: il valore della query di metriche o della formula configurata. Il modulo dei criteri non ha un selettore del tipo di filtro; mostra **Metrica**, **Aggregazione**, **Condizione** e **Soglia**.

### Tipi di aggregazione

| Aggregazione | Descrizione |
| --- | --- |
| Media | Valore medio nella finestra di tempo |
| Somma | Somma di tutti i valori |
| Valore massimo | Valore più alto nella finestra di tempo |
| Valore minimo | Valore più basso nella finestra di tempo |
| Tutti i valori | Tutti i valori devono soddisfare il criterio e coprire tutta la finestra di tempo |
| Qualsiasi valore | Almeno un valore deve corrispondere |

### Condizioni

Le soglie statiche vengono confrontate con il **Soglia** che inserite: **Maggiore di**, **Minore di**, **Maggiore o uguale a**, **Minore o uguale a**, **Uguale a** e **Diverso da**. **Nessun dato** è vera quando la query non ha restituito nulla nella finestra, **Dati presenti** quando ha restituito qualcosa.

Il rilevamento delle anomalie rispetto a una baseline non richiede soglie. Scegliete una di queste condizioni, e il modulo mostra invece **Sensibilità** e **Finestra di riferimento**:

| Condizione | Corrisponde quando il valore |
| --- | --- |
| **Anomalmente alto** | Sale sopra l'intervallo atteso |
| **Anomalmente basso** | Scende sotto l'intervallo atteso |
| **Anomalo** | Esce dall'intervallo atteso in una delle due direzioni |

Ogni campione viene confrontato con una baseline della stessa ora della settimana costruita sulla **Finestra di riferimento** (14 giorni per impostazione predefinita; 28, 60 o 90 giorni). **Sensibilità** stabilisce quanto è ampio l'intervallo atteso: **Bassa (4σ — solo deviazioni gravi)**, **Media (3σ — consigliata)**, quella predefinita, oppure **Alta (2σ — più rumorosa, servizi molto stabili)**. Le condizioni di anomalia restano in uno stato «Learning» e non producono avvisi finché quell'ora della settimana non ha due settimane di storico. Questo monitor filtra le sue query per attributi, quindi ogni query, e ogni serie di una query raggruppata, viene confrontata con il proprio storico, fin dove vengono conservate le vostre metriche. Se sono meno di due settimane, una somma, un conteggio o una query su un istogramma resta per sempre in quello stato, e tutto il resto viene confrontato con tutte le serie della metrica. Un percentile di un istogramma resta sempre in quello stato.

**Se nessun dato**, in **Altri campi**, decide cosa succede quando la query non restituisce nulla nella finestra: **Ignore** (predefinito) non corrisponde, **Trigger** tratta il silenzio come il problema e **Treat As Zero** confronta uno zero. Il tempo in cui OneUptime stesso non stava ricevendo non è mai assenza di dati: un controllo la cui finestra lo contiene attende invece, come spiega [Quando OneUptime non riceve dati](/docs/monitor/when-oneuptime-is-not-receiving).

## Modelli di avviso pronti

L'elenco di **Su cosa avvisare** contiene questi modelli, raggruppati per categoria. Ognuno compila due criteri: uno che segna il monitor offline e apre un incidente e un avviso finché la condizione vale, e uno che lo riporta online quando non vale più.

| Modello | Categoria | Scatta quando | Gravità |
| --- | --- | --- | --- |
| Cluster Stopped Reporting | Disponibilità | Dall'agente del cluster non arrivano dati per 10 minuti | Critico |
| CrashLoopBackOff Detection | Carico di lavoro | Un container si è riavviato più di una volta in 15 minuti ed è stato pronto per meno della metà di essi | Critico |
| Pod Stuck in Pending | Pianificazione | Un pod è nella fase Pending in ogni campione di una finestra di 15 minuti | Avviso |
| Node Not Ready | Nodo | Un nodo segnala NotReady o smette di segnalare il suo stato (Unknown) | Critico |
| Node Under Pressure | Nodo | Un nodo segnala MemoryPressure, DiskPressure o PIDPressure per 10 minuti | Avviso |
| High Node CPU Utilization | Nodo | L'utilizzo medio della CPU di un nodo supera il 90% della sua CPU allocabile | Avviso |
| High Node Memory Utilization | Nodo | Il working set medio della memoria di un nodo supera l'85% della sua memoria allocabile | Avviso |
| Deployment Replica Mismatch | Carico di lavoro | Un deployment ha meno repliche disponibili di quelle desiderate per 15 minuti | Avviso |
| StatefulSet Replica Mismatch | Carico di lavoro | Uno StatefulSet ha meno repliche pronte di quelle desiderate per 15 minuti | Avviso |
| Job Failures | Carico di lavoro | Un pod di un job è fallito in 15 minuti | Avviso |
| etcd No Leader | Piano di controllo | etcd non ha un leader eletto | Critico |
| API Server Request Saturation | Piano di controllo | Il server API mantiene 200 o più richieste in corso per tutta la finestra | Critico |
| Scheduler Backlog | Pianificazione | La coda dei pod in attesa dello scheduler non è vuota per 5 minuti | Avviso |
| High Node Disk Usage | Archiviazione | Il filesystem di un nodo è pieno oltre il 85% | Avviso |
| Node Image Disk Almost Full | Archiviazione | Il disco su cui un nodo tiene le immagini dei container è pieno oltre il 85% | Avviso |
| PVC Almost Full | Archiviazione | Una richiesta di volume persistente è piena oltre il 90% | Avviso |
| DaemonSet Pods Not Ready | Carico di lavoro | Un DaemonSet ha nodi senza un suo pod pronto per 15 minuti | Avviso |
| DaemonSet Misscheduled Nodes | Carico di lavoro | Un DaemonSet esegue pod su nodi che non corrispondono più al suo selettore di nodi, alla sua affinità o alle sue tolleranze | Avviso |
| High Node CPU Request Commitment | Nodo | La somma delle richieste di CPU dei container di un nodo supera il 90% della sua CPU allocabile | Avviso |
| High Node Memory Request Commitment | Nodo | La somma delle richieste di memoria dei container di un nodo supera il 90% della sua memoria allocabile | Avviso |
| HPA Saturated at Max Replicas | Carico di lavoro | Un HPA scalato sopra il suo `minReplicas` lavora al 90% o più del suo `maxReplicas` | Critico |
| Pod Memory Saturating Container Limit | Carico di lavoro | Un pod usa più del 90% del limite di memoria dei suoi container | Critico |
| Pod CPU Saturating Container Limit | Carico di lavoro | Un pod usa più del 90% del limite di CPU dei suoi container | Avviso |
| Cluster Daily Cost Over Budget | Costo | Il costo del cluster nell'ultimo giorno supera 100, un budget da adattare al vostro | Avviso |
| Namespace Daily Cost Over Budget | Costo | Il costo di un namespace nell'ultimo giorno supera 20, un budget da adattare al vostro | Avviso |
| High Idle Spend | Costo | Oltre il 40% del costo del cluster nell'ultimo giorno è servito a pagare capacità inutilizzata | Avviso |

I modelli basati su metriche per oggetto valutano ogni nodo, pod, deployment, job, DaemonSet o HPA separatamente, quindi un cluster con diversi pod non sani riceve un incidente per pod invece di uno per l'intero cluster.

I modelli dei costi leggono le metriche che OneUptime scrive a partire dalle righe di costo orarie dell'agente, un punto all'ora, quindi sommano l'ultimo giorno; i loro budget sono nella valuta del cluster, USD per impostazione predefinita.

**High Node CPU Request Commitment** e **High Node Memory Request Commitment** contano solo le request dei pod che non sono terminati, come fa lo scheduler. Il cluster continua a riportare le request di un pod Succeeded o Failed, come quello di un Job terminato, finché il pod non viene eliminato: queste non vengono contate.

**Node Image Disk Almost Full** legge il disco su cui, secondo il kubelet, ogni container in esecuzione scrive i propri file, perché l'agente non riporta da sé il disco delle immagini di un nodo. Nelle configurazioni abituali è il disco delle immagini, ma non su ogni nodo: dove un nodo tiene le immagini sul suo filesystem root, come la maggior parte, è il filesystem root, quindi il modello scatta insieme a **High Node Disk Usage**; con il filesystem delle immagini separato del kubelet (`KubeletSeparateDiskGC`) è il disco su cui scrivono i container e non quello delle immagini; e un nodo senza container in esecuzione non riporta nulla. I consigli di un cluster lo propongono quando qualche nodo tiene le immagini su un disco proprio, cosa che l'elenco dei nodi mostra allora nella colonna **Disco delle immagini**; l'elenco di **Su cosa avvisare** lo contiene per qualsiasi cluster. Per impostazione predefinita il kubelet elimina le immagini inutilizzate quando un disco che contiene le immagini è pieno all'85% ed espelle i pod quando ne resta libero meno del 15%, quindi questo modello e **High Node Disk Usage** scattano all'85% e riportano il monitor online all'80%, il livello a cui la pulizia delle immagini riporta il disco. Su un nodo le cui immagini hanno un disco proprio, il kubelet espelle i pod in base al filesystem root dal 90%, quindi lì **High Node Disk Usage** scatta prima che inizi l'espulsione.

**Cluster Stopped Reporting** scatta quando dall'agente del cluster non arriva nulla per dieci minuti: l'agente è stato disinstallato o va continuamente in crash, la sua chiave API è stata revocata, ha perso la connessione a OneUptime, oppure il server API del cluster ha smesso di rispondergli. Si risolve quando i dati tornano ad arrivare. Quando i dati smettono di arrivare, gli altri modelli non hanno nulla da confrontare e mantengono il loro ultimo stato, quindi è questo il modello che ve lo segnala.

> [!NOTE]
> **CrashLoopBackOff Detection** somma `k8s.container.restarts.increase`, che l'agente invia con ogni campione: i riavvii dal suo campione precedente del container. Così conta ogni riavvio per quanto distanti siano i campioni, si risolve da solo quando i riavvii si fermano, e un pod ricreato inizia un nuovo conteggio invece di essere letto come riavvii. Un agente più vecchio non invia `k8s.container.restarts.increase`: prima [aggiornatelo](/docs/monitor/kubernetes-agent#aggiornamento). Un monitor creato dal modello prima di allora legge quanto è cresciuto `k8s.container.restarts` entro ogni minuto, e così perde circa la metà dei riavvii di un crash loop: eliminatelo e create di nuovo il modello.

> [!NOTE]
> **Job Failures** somma `k8s.job.failed_pods.increase`, che l'agente invia con ogni campione: i pod del Job falliti dal suo campione precedente del Job. Così conta ogni fallimento per quanto distanti siano i campioni, si risolve da solo quando i fallimenti si fermano, e un Job ricreato con lo stesso nome inizia un nuovo conteggio invece di essere letto come fallimenti. I fallimenti precedenti al primo campione di un Job da parte dell'agente sono il punto di partenza del suo conteggio, quindi un Job che fallisce nel suo primo mezzo minuto e non riprova mai può passare inosservato. Un agente più vecchio non invia `k8s.job.failed_pods.increase`: prima [aggiornatelo](/docs/monitor/kubernetes-agent#aggiornamento). Un monitor creato dal modello prima di allora legge quanto è cresciuto `k8s.job.failed_pods` entro ogni minuto, e così perde circa la metà dei fallimenti: eliminatelo e create di nuovo il modello.

### Cogliere le cause, non solo i sintomi

I modelli a livello di nodo (High Node CPU Utilization, High Node Memory Utilization, Node Not Ready, Pod Stuck in Pending) scattano alla *fine* di una catena di esaurimento delle risorse, quando il cluster è già degradato. Tre modelli scattano all'*inizio*, che di solito è dove si trova la soluzione:

- **Pod Memory Saturating Container Limit** e **Pod CPU Saturating Container Limit** colgono un carico di lavoro schiacciato contro i propri limiti. Superare un limite di memoria provoca subito un OOMKill; superare un limite di CPU fa sì che il kernel limiti il pod, che rallenta senza mai dare errori. Entrambi sono la causa abituale dietro CrashLoopBackOff e latenze inspiegabili.
- **HPA Saturated at Max Replicas** coglie un autoscaler senza più margine. Un carico di lavoro con limiti per pod troppo bassi viene limitato o terminato, gonfiando proprio la metrica su cui scala l'HPA: l'autoscaler continua così ad aggiungere repliche tutte ugualmente a corto di risorse, finché non raggiunge il tetto. Alzare i limiti è la soluzione; alzare `maxReplicas` peggiora le cose.

Attivateli insieme in ogni namespace che esegue un carico di lavoro con autoscaling: la combinazione distingue «ha davvero bisogno di più capacità» da «ha poche risorse per pod».

> [!NOTE]
> I due modelli sul limite del pod dividono l'utilizzo del pod per la **somma** dei limiti dei suoi container, quindi i pod con sidecar vengono misurati correttamente. Il dato di memoria del pod del kubelet include la cache delle pagine recuperabile, quindi un carico di lavoro che usa molti file può restare alto nel modello della memoria senza mai subire un OOMKill: leggetelo come «si avvicina al limite», non «sta per essere terminato».

## Risoluzione dei problemi

:::details Il cluster non è nell'elenco Cluster Kubernetes
I cluster si registrano da soli a partire dai dati dell'agente, con il `clusterName` con cui è stato installato l'agente. Verificate che i pod dell'agente siano in esecuzione e che il cluster compaia in **Prodotti → Infrastruttura → Kubernetes → Tutti i cluster**. [Agente Kubernetes (installazione Helm)](/docs/monitor/kubernetes-agent) copre l'installazione e cosa controllare quando non arrivano dati.
:::

:::details Un modello del piano di controllo non scatta mai
**etcd No Leader**, **API Server Request Saturation** e **Scheduler Backlog** leggono metriche che raccoglie solo la raccolta del piano di controllo dell'agente. Attivate `controlPlane.enabled` nei valori Helm dell'agente; è disattivata per impostazione predefinita. Così si legge l'API server. etcd e lo scheduler girano sui nodi del piano di controllo, quindi **etcd No Leader** e **Scheduler Backlog** richiedono anche `controlPlane.etcd.endpoints` e `controlPlane.scheduler.endpoints` impostati su indirizzi che il pod dell'agente può raggiungere (si veda [Attivare il monitoraggio del piano di controllo](/docs/telemetry/kubernetes-agent#attivare-il-monitoraggio-del-piano-di-controllo)). I cluster gestiti (EKS, GKE, AKS) non espongono questi endpoint, quindi su di essi questi monitor non ricevono mai dati.
:::

:::details Una soglia di CPU non scatta mai
**Consumo CPU del Pod** e **Consumo CPU del nodo** sono espresse in core, non in percentuale, quindi una soglia di `80` significa 80 core. Impostate la soglia in core, oppure partite da **High Node CPU Utilization** o da **Pod CPU Saturating Container Limit**, che confrontano una percentuale.
:::

:::details CrashLoopBackOff Detection non è scattato per un riavvio
Il modello scatta quando un container si riavvia più di una volta in 15 minuti mentre è stato pronto per meno della metà di essi, quindi un singolo riavvio isolato (o un container che si è riavviato ed è tornato subito) non avvisa. Legge `k8s.container.restarts.increase`, che un agente più vecchio non invia: [aggiornate l'agente](/docs/monitor/kubernetes-agent#aggiornamento). Un monitor creato dal modello prima di allora legge quanto è cresciuto `k8s.container.restarts` tra due campioni dello stesso minuto, e perde i riavvii tra i campioni di due minuti: eliminatelo e create di nuovo il modello. Se `filters.metrics.include` elenca le metriche che l'agente invia, aggiungete `k8s.container.restarts.increase`. Un monitor limitato a un carico di lavoro ha bisogno anche dei nomi dei carichi di lavoro su `k8s.container.restarts.increase`, che un agente più vecchio invia senza: [aggiornate l'agente](/docs/monitor/kubernetes-agent#aggiornamento).
:::

:::details Job Failures non è scattato per un Job fallito
Il modello scatta quando un pod di un Job fallisce in 15 minuti, e si risolve quindici minuti dopo l'ultimo fallimento. Legge `k8s.job.failed_pods.increase`, che un agente più vecchio non invia: [aggiornate l'agente](/docs/monitor/kubernetes-agent#aggiornamento). Un monitor creato dal modello prima di allora legge quanto è cresciuto `k8s.job.failed_pods` tra due campioni dello stesso minuto, e perde i fallimenti tra i campioni di due minuti: eliminatelo e create di nuovo il modello. I fallimenti precedenti al primo campione di un Job da parte dell'agente sono il punto di partenza del suo conteggio, quindi un Job il cui unico pod fallisce nel suo primo mezzo minuto passa inosservato. Se `filters.metrics.include` elenca le metriche che l'agente invia, aggiungete `k8s.job.failed_pods.increase`. Un monitor limitato a un carico di lavoro deve nominare il Job stesso: i pod falliti di un Job portano il suo nome e il suo namespace, non il CronJob che lo ha creato.
:::

## Passaggi successivi

:::cards
- [Agente Kubernetes (installazione Helm)](/docs/monitor/kubernetes-agent): Installare, aggiornare e regolare l'agente con Helm.
- [Agent Kubernetes](/docs/telemetry/kubernetes-agent): Filtri per namespace, metriche del piano di controllo, filtri di gravità dei log e l'agente IA.
- [Monitor metriche](/docs/monitor/metrics-monitor): Avvisare su qualsiasi metrica, comprese le metriche personalizzate ed eBPF dell'agente.
- [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating): Mettere il pod o il nodo in violazione nei titoli degli incidenti.
:::
