# Monitor Proxmox

Un monitor Proxmox sorveglia un cluster Proxmox VE – i suoi nodi, le VM e i container LXC, lo storage, lo stato HA, la copertura dei job di backup e la replica dello storage – e vi avvisa quando un nodo va offline, un guest si ferma o lo storage si riempie. Legge le metriche `pve_*` raccolte dall'agente Proxmox di OneUptime, quindi niente viene sondato dall'esterno.

:::cards
- [Creare il monitor](#creare-un-monitor-proxmox): Sei passaggi nella dashboard.
- [Modelli](#modelli-di-avviso-pronti): Quindici avvisi pronti, un incidente per nodo, guest o volume, e due sulle notifiche di Proxmox VE stesso.
- [Identità delle risorse](#identità-delle-risorse): Come puntare a un singolo nodo, guest o volume di storage.
- [Metriche](#metriche-raccolte): Ogni serie `pve_*` su cui il monitor può avvisare.
:::

## Come funziona

L'agente Proxmox di OneUptime viene eseguito su una macchina che raggiunge l'API di Proxmox VE. Ogni 30 secondi interroga i collector di cluster di prometheus-pve-exporter una volta e i suoi collector di nodo una volta per ogni nodo, etichetta ogni serie con la risorsa che descrive e invia le metriche a OneUptime tramite OTLP, contrassegnate con il nome del cluster, `proxmox.cluster.name`. I primi dati registrano il cluster. Proxmox VE 9 e successivi possono invece inviare le metriche in modo nativo, senza installare nulla; vedete [l'invio nativo](#linvio-nativo-di-proxmox-ve).

Un monitor Proxmox è legato a un cluster. Ogni minuto esegue la sua query sulle metriche di quel cluster e confronta il risultato con i suoi criteri.

```mermaid title="Da un cluster Proxmox all'incidente"
flowchart TB
    subgraph site["La vostra rete"]
        direction LR
        pve["API di Proxmox VE"] --> agent["Agente Proxmox<br/>di OneUptime"]
    end
    agent -->|"metriche pve<br/>tramite OTLP"| oneuptime["OneUptime"]
    native["Invio nativo di<br/>Proxmox VE 9"] -.->|"alternativa"| oneuptime
    oneuptime -->|"primi dati"| registered["Cluster registrato"]
    oneuptime --> monitor["Monitor Proxmox"]
    monitor -->|"ogni minuto"| criteria{"Criteri soddisfatti?"}
    criteria -->|"sì"| incident["Incidente o avviso"]
    criteria -->|"no"| online["Monitor online"]
```

## Prima di iniziare

- **Installate l'agente Proxmox** dove possa raggiungere l'API di Proxmox VE, con un token API di sola lettura. La [guida all'agente Proxmox](/docs/telemetry/proxmox) copre il token, l'installazione e l'invio nativo.
- **Verificate che il cluster sia registrato.** Compare in **Prodotti → Infrastruttura → Proxmox → Tutti i cluster**, con il nome del `PROXMOX_CLUSTER_NAME` dell'agente, circa un minuto dopo la prima raccolta.

## Creare un monitor Proxmox

:::steps
### Iniziare un nuovo monitor

Andate in **Monitor** e fate clic su **Crea monitor**.

### Scegliere Proxmox

In **Tipo di monitor**, fate clic su **Altri tipi di monitor** e scegliete **Proxmox** in **Infrastruttura**, oppure digitate `proxmox` nella casella di ricerca. Inserite un **Nome** – viene usato nei titoli di incidenti e avvisi – e fate clic su **Avanti**.

### Scegliere il cluster

In **Proxmox Monitor Configuration**, scegliete il cluster da **Cluster Proxmox**. Ogni cluster che ha inviato dati è nell'elenco. Una volta scelto, una riga sotto il campo dice se arrivano dati. **Aggiungi cluster Proxmox** apre i passi di configurazione con le vostre chiavi già inserite, che attendono i primi dati.

### Scegliere cosa sorvegliare

Un nuovo monitor parte da **Cluster Stopped Reporting**, in **Su cosa avvisare**. Per controllare altro:

- **Cambia** – scegliete un altro [modello](#modelli-di-avviso-pronti). Imposta le metriche, i filtri, l'aggregazione, l'intervallo di tempo e le soglie, e sostituisce i criteri più sotto con i propri. Potete comunque cambiare l'**Intervallo di tempo**.
- **Custom Metric** (in **Altri campi**) – scegliete una metrica da **Proxmox Metric**, poi impostate **Aggregazione** e **Intervallo di tempo**. I [filtri](#impostazioni-del-monitor) la restringono a un tipo di risorsa o a una singola risorsa.
- **Avanzato** (in **Altri campi**) – costruite voi query e formule in **Seleziona metriche**, per esempio una percentuale di memoria da `pve_memory_usage_bytes / pve_memory_size_bytes`. Usate **Raggruppa per** `id` per giudicare ogni risorsa separatamente.

### Rivedere i criteri

Aprite ogni criterio in **Criteri** e verificatene **Metrica**, **Aggregazione**, **Condizione** e **Soglia**. Un modello li compila. Con **Custom Metric** o **Avanzato**, il monitor parte con i [criteri predefiniti](#criteri-predefiniti), che notano solo una metrica che non invia dati, quindi impostate la vostra soglia.

### Creare il monitor

Fate clic su **Crea monitor**. OneUptime apre la pagina del monitor e lo valuta ogni minuto. Gli incidenti e gli avvisi che genera compaiono anche nelle pagine **Incidenti** e **Avvisi** del cluster.
:::

> [!TIP]
> Per configurare più modelli alla volta, aprite il cluster da **Prodotti → Infrastruttura → Proxmox** e andate in **Raccomandazioni**. Scegliete i modelli che volete, scegliete chi viene avvisato, e OneUptime crea un monitor per modello.

## Impostazioni del monitor

| Campo | Scheda | Cosa fa |
| --- | --- | --- |
| **Cluster Proxmox** | Tutte | Obbligatorio. Limita ogni query a `resource.proxmox.cluster.name`. |
| **Ambito della risorsa** | Custom Metric, Avanzato | Facoltativo. **Nodo**, **Guest (VM / container)**, **Archiviazione** o **Cluster**: una corrispondenza esatta su `pve.scope`. |
| **PVE ID** | Custom Metric, Avanzato | Facoltativo. Corrispondenza esatta su `pve.id`: un nome di nodo (`pve1`), un VMID (`100`) o `<node>/<storage>` (`pve1/local`). Abbinatelo a un ambito per puntare a una singola risorsa. |
| **Nome del nodo** | Custom Metric, Avanzato | Facoltativo. Solo le serie proprie di un nodo (`pve.scope = node` e `pve.id`). Non può selezionare i guest o lo storage di quel nodo. |
| **Guest ID** | Custom Metric, Avanzato | Facoltativo. Corrispondenza esatta sull'etichetta grezza `id`, come `qemu/100` o `lxc/101`. Quando è impostato, gli altri filtri vengono ignorati. |
| **Proxmox Metric** | Custom Metric | Una metrica del [catalogo](#metriche-raccolte). |
| **Aggregazione** | Custom Metric | Come vengono combinati i campioni: **Media**, **Massimo**, **Minimo**, **Somma** o **Conteggio**. Parte dall'aggregazione abituale della metrica. |
| **Intervallo di tempo** | Tutte | La finestra mobile che la query legge, da **Past 1 Minute** a **Past 365 Days**. Un nuovo monitor parte da **Past 1 Minute**; i modelli impostano la propria. |
| **Seleziona metriche** | Avanzato | Il costruttore di query: **Metrica**, **Aggrega per**, **Filtra per attributi**, **Raggruppa per**, più **Aggiungi metrica** e **Aggiungi formula** per combinare le query. |

## Identità delle risorse

Ogni serie porta un'etichetta di punto dati `id` che indica la risorsa Proxmox a cui appartiene:

| Valore di `id` | Risorsa |
| --- | --- |
| `node/<name>` | Un nodo del cluster, per esempio `node/pve1`. |
| `qemu/<vmid>` | Una macchina virtuale QEMU, per esempio `qemu/100`. |
| `lxc/<vmid>` | Un container LXC, per esempio `lxc/101`. |
| `storage/<node>/<storage>` | Un volume di storage su un nodo, per esempio `storage/pve1/local`. |

Un'eccezione: le serie di replica (`pve_replication_*`) portano l'id del **job** di replica in `id` (per esempio `100-0`). Le serie proprie del cluster, come il quorum (`pve_up`) e `pve_not_backed_up_total`, portano `cluster/<name>`.

I filtri confrontano per uguaglianza, non per prefisso, quindi l'agente divide anche `id` in tre attributi su cui potete filtrare. I modelli si basano su di essi:

| Attributo | Valori | Per `qemu/100` |
| --- | --- | --- |
| `pve.scope` | `node`, `guest`, `storage`, `cluster` (`qemu` e `lxc` sono entrambi `guest`) | `guest` |
| `pve.type` | `node`, `qemu`, `lxc`, `storage` | `qemu` |
| `pve.id` | Tutto ciò che segue il primo `/` di `id` (`pve1`, `100`, `pve1/local`) | `100` |

Filtrate su `pve.scope` o `pve.type` per un tipo di risorsa, su `pve.id` o `id` per una singola risorsa, e raggruppate per `id` per giudicare ogni risorsa separatamente.

## Modelli di avviso pronti

L'elenco di **Su cosa avvisare** offre 15 modelli. Ognuno costruisce un monitor completo: query, filtri di attributi, un raggruppamento, un criterio che scatta e uno che ripristina. La maggior parte raggruppa per `id`, così ogni nodo, guest, volume o job riceve il proprio incidente e il proprio avviso. Le soglie sono punti di partenza modificabili.

I modelli leggono gli ultimi 5 minuti, salvo diversa indicazione nella tabella. Un criterio scatta solo quando la condizione vale per ogni minuto della sua finestra, e un criterio a soglia si ripristina il 10% oltre la sua soglia, così un valore che oscila sul limite non cambia stato di continuo.

| Modello | Gravità | Sorveglia | Scatta quando | Si ripristina quando |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Critico | `pve_up`, Count sull'intero cluster, ultimi 10 minuti | Nessun dato per tutta la finestra | I dati tornano ad arrivare |
| Node Offline | Critico | `pve_up` per `pve.scope = node`, Min per `id` | Sotto 1 | A 1 |
| Guest Down | Avviso | `pve_up` e `pve_onboot_status` per `pve.scope = guest`, Min per `id` | `pve_up` è sotto 1 mentre `pve_onboot_status` è 1 | `pve_up` torna a 1, oppure l'avvio al boot viene disattivato |
| Cluster Quorum at Risk | Critico | `pve_up` ÷ `pve_node_info` × 100 per `pve.scope = node` (entrambi Somma): la quota di nodi online | 50% o meno | Sopra il 55% |
| Node Restarted | Avviso | `pve_uptime_seconds` e `pve_up` per `pve.scope = node`, Min per `id` | `pve_uptime_seconds` è sotto 900 (15 minuti) mentre `pve_up` è 1 | `pve_uptime_seconds` è a 990 o più, oppure `pve_up` è 0 |
| High Node CPU Usage | Avviso | `pve_cpu_usage_ratio` per `pve.scope = node`, Avg per `id` | Sopra 0,9 (il 90% dei core del nodo) | A 0,81 o meno |
| High Node Memory Usage | Avviso | `pve_memory_usage_bytes` ÷ `pve_memory_size_bytes` × 100 per `pve.scope = node`, per `id` | Sopra l'85% | Al 76,5% o meno |
| High Guest CPU Usage | Avviso | `pve_cpu_usage_ratio` per `pve.scope = guest`, Avg per `id`, ultimi 15 minuti | Sopra 0,95 (il 95% delle sue vCPU) per tutti i 15 minuti | A 0,855 o meno |
| Storage Unavailable | Critico | `pve_up` per `pve.scope = storage`, Min per `id` | Sotto 1 | A 1 |
| Storage Near Full | Avviso | `pve_disk_usage_bytes` ÷ `pve_disk_size_bytes` × 100 per `pve.scope = storage`, per `id` | Sopra l'85% | Al 76,5% o meno |
| Container Root Disk Near Full | Avviso | Lo stesso rapporto del disco per `pve.type = lxc`, per `id` | Sopra il 90% | All'81% o meno |
| HA Resource in Error State | Critico | `pve_ha_state` per `state = error`, Max per `id` | Sopra 0 | A 0 |
| Guest Not Backed Up | Avviso | `pve_not_backed_up_total`, Max (un'unica serie per il cluster) | Sopra 0 | A 0 |
| Backup Running Too Long | Avviso | `pve_lock_state` per `pve.scope = guest` e `state = backup`, Min per `id`, ultime 6 ore | Sopra 0 | A 0 |
| Replication Failing | Critico | `pve_replication_failed_syncs`, Max per `id` (l'id del job) | Sopra 0 | A 0 |

**Gravità** è l'etichetta che mostra il selettore. L'incidente e l'avviso creati da un modello partono dalla gravità di incidente e di avviso più alta del vostro progetto; cambiatele nei criteri.

- **Cluster Stopped Reporting** scatta quando dal cluster non arriva nulla per dieci minuti: l'agente Proxmox o il suo pve-exporter si è fermato, ha perso la connessione a OneUptime o si è visto revocare il token, l'API di Proxmox ha smesso di rispondergli, oppure tutti i nodi di un invio nativo sono rimasti in silenzio. Si risolve quando i dati tornano ad arrivare. Quando i dati smettono di arrivare, gli altri modelli non hanno nulla da confrontare e mantengono il loro ultimo stato, quindi è questo il modello che ve lo segnala.
- **I modelli di guasto usano Minimo**, così una sola raccolta in cui la risorsa era giù li fa scattare invece di essere nascosta dalle raccolte in cui era attiva.
- **Guest Down** considera solo i guest impostati per avviarsi al boot: se ne fermate uno di proposito avvisa comunque, quindi disattivatene prima l'avvio al boot.
- **Cluster Quorum at Risk** conta i nodi online. pve-exporter riporta anche il quorum stesso, come `pve_up` per `cluster/<name>`: 1 finché il cluster ha il quorum.
- **Node Restarted** scatta per un nodo attivo che è in funzione da meno di 15 minuti: si è riavviato, oppure si è bloccato ed è tornato. Si risolve quando il nodo è attivo da 16,5 minuti, il 10% oltre la soglia; un nodo giù fa scattare invece **Node Offline**.
- **High Guest CPU Usage** è più alto e più lento del modello dei nodi: un guest deve usare le sue vCPU, quindi avvisa solo uno che non scende mai.
- **Le formule di rapporto** prendono la **Somma** di entrambi i lati. Entrambi provengono dalla stessa raccolta, quindi il risultato è una vera percentuale.
- **Container Root Disk Near Full** esclude le VM QEMU: il loro utilizzo del disco vale 0 senza il guest agent di QEMU.
- **Storage Unavailable** scatta quando uno storage che Proxmox VE elenca per un nodo smette di essere disponibile: una condivisione che non si riesce a montare, un Proxmox Backup Server irraggiungibile, un pool scomparso. I guest con dischi su di esso si bloccano o non si avviano, e i backup verso di esso falliscono.
- **Guest Not Backed Up** copre solo l'appartenenza ai job di backup. pve-exporter non dice se i backup sono stati eseguiti o sono riusciti; raggruppate `pve_not_backed_up_info` per `id` per elencare i guest.
- **Backup Running Too Long** scatta quando una VM o un container è bloccato da un backup in ogni raccolta per sei ore: un backup rimasto appeso, oppure una destinazione troppo lenta per il guest. Finché il lock resta, il guest non può essere migrato, né avere uno snapshot, né essere sottoposto di nuovo a backup.
- **L'obsolescenza della replica** (adesso meno l'ultima sincronizzazione) non può generare avvisi, perché i criteri non hanno aritmetica sul tempo. La pagina **Panoramica** del cluster la mostra; avvisate invece con **Replication Failing**.

### Avvisi sulle notifiche di Proxmox VE

Altri due avvisi leggono le notifiche di Proxmox VE stesso, che il cluster invia come log una volta che [le inviate a OneUptime](/docs/telemetry/proxmox#invia-le-notifiche-di-proxmox-ve). Sono monitor dei log, proposti nella pagina **Raccomandazioni** del cluster, e funzionano sia con l'agente sia con l'invio nativo.

| Modello | Gravità | Sorveglia | Scatta quando | Si ripristina quando |
| --- | --- | --- | --- | --- |
| Backup Job Failed | Avviso | Log delle notifiche con `pve.notification.type = vzdump` e `pve.notification.severity = error`, per nodo e job, ultimi 60 minuti | Un job di backup segnala un errore | L'esecuzione successiva dello stesso job riesce |
| Node Fenced | Critico | Log delle notifiche con `pve.notification.type = fencing`, per nodo, ultimi 30 minuti | Proxmox VE isola un nodo (fencing) | Quel nodo non viene isolato di nuovo per 30 minuti |

Ogni nodo e ogni job di backup riceve il proprio incidente e il proprio avviso. L'avviso di un job di backup fallito resta aperto finché un'esecuzione successiva dello stesso job non riesce, per quanto tempo ci voglia.

### L'invio nativo di Proxmox VE

Proxmox VE 9 e successivi possono inviare le metriche tramite il loro server di metriche OpenTelemetry integrato, senza installare nulla: vedete la [guida all'agente Proxmox](/docs/telemetry/proxmox). OneUptime trasforma l'invio nelle stesse serie `pve_*`, quindi il catalogo e i modelli di CPU, memoria e storage funzionano con esso.

Funzionano anche **Node Offline** e **Cluster Quorum at Risk**: ogni nodo invia solo il proprio stato, quindi un nodo che smette di comunicare viene segnalato come giù (`pve_up` = 0) dai nodi ancora vivi; vedete [Quando un nodo smette di comunicare](/docs/telemetry/proxmox#quando-un-nodo-smette-di-inviare-dati). **Guest Down**, **HA Resource in Error State**, **Guest Not Backed Up**, **Backup Running Too Long** e **Replication Failing** hanno bisogno di dati che solo l'agente raccoglie. Anche i due [avvisi sulle notifiche](#avvisi-sulle-notifiche-di-proxmox-ve) funzionano con l'invio nativo: Proxmox VE invia da sé le sue notifiche.

## Metriche raccolte

L'agente interroga prometheus-pve-exporter ogni 30 secondi: i suoi collector di cluster una volta, su `PVE_HOST`, e i suoi collector di nodo una volta per ogni nodo in `PVE_NODES`, perché leggono solo il nodo che l'exporter interroga. I collector di nodo sono `config` (avvio al boot) e `replication`; i collector `backup-info` (cluster) e `replication` dell'exporter sono entrambi attivi per impostazione predefinita.

### Disponibilità

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `pve_up` | — | 1 quando il nodo, il guest o lo storage è attivo, altrimenti 0. Per `cluster/<name>`, 1 finché il cluster ha il quorum. |
| `pve_uptime_seconds` | secondi | Uptime del nodo o del guest. |
| `pve_version_info` | count | La release di Proxmox VE, nelle sue etichette. Sempre 1. |

### Nodo

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `pve_node_info` | count | Metadati del nodo, sempre 1 finché il nodo comunica. Una somma addiziona ogni raccolta di un minuto, quindi non conta i nodi. |
| `pve_cpu_usage_ratio` | ratio | CPU in uso come rapporto da 0 a 1 rispetto alla CPU disponibile. |
| `pve_cpu_usage_limit` | cores | CPU disponibile, in core. Per un guest, le sue vCPU. |
| `pve_memory_usage_bytes` | bytes | Memoria in uso. |
| `pve_memory_size_bytes` | bytes | Memoria totale. |

Le serie di CPU e memoria vengono comunicate anche per ogni guest, sugli id `qemu/*` e `lxc/*`.

### Guest

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `pve_guest_info` | count | Metadati del guest (nome, nodo, tipo `qemu` o `lxc`) nelle etichette. Sempre 1. |
| `pve_network_receive_bytes` | bytes | Byte ricevuti dal guest. Un contatore sull'intera vita. |
| `pve_network_transmit_bytes` | bytes | Byte inviati dal guest. Un contatore sull'intera vita. |
| `pve_disk_read_bytes` | bytes | Byte letti dal disco dal guest. Un contatore sull'intera vita. |
| `pve_disk_write_bytes` | bytes | Byte scritti sul disco dal guest. Un contatore sull'intera vita. |
| `pve_onboot_status` | count | 1 quando il guest si avvia al boot del nodo. Un guest fermo con questa impostazione è di solito un'interruzione non pianificata. |
| `pve_lock_state` | — | Il lock che Proxmox VE tiene su un guest mentre un'operazione lo modifica, una serie per lock (`backup`, `migrate`, `snapshot`, …), a 1 su quello attivo. Filtrate sull'etichetta `state`. |

### Archiviazione

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `pve_disk_usage_bytes` | bytes | Byte usati sul disco o sullo storage. Per un guest QEMU vale 0 a meno che non sia installato il guest agent di QEMU. |
| `pve_disk_size_bytes` | bytes | Dimensione totale del disco o dello storage. |
| `pve_storage_shared` | count | 1 quando ogni nodo del cluster può usare lo storage, come NFS o Ceph; 0 quando può farlo solo il suo nodo. |
| `pve_storage_info` | count | Metadati dello storage, sempre 1 finché esiste. Una somma addiziona ogni raccolta di un minuto, quindi non conta i volumi. |

### HA

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `pve_ha_state` | — | Una serie per stato HA (`started`, `stopped`, `error`, …) per ogni risorsa HA, a 1 sul suo stato attuale. Filtrate sull'etichetta `state` per avvisare su uno stato. |

### Backup

Provengono dal collector `backup-info` dell'exporter, a livello di cluster. Riportano solo la copertura dei **job** di backup:

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `pve_not_backed_up_total` | count | Guest che non fanno parte di alcun job di backup. Un'unica serie per il cluster, `id` `cluster/<name>`, riportata anche a 0. |
| `pve_not_backed_up_info` | count | Una serie per ogni guest non coperto, sempre 1, etichettata con l'`id` del guest. Scompare appena il guest entra in un job di backup. |

### Replica

Provengono dal collector `replication` dell'exporter, a livello di nodo, letto da ogni nodo in `PVE_NODES`. Le serie esistono solo quando il cluster ha job di replica, e portano l'id del job in `id`:

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `pve_replication_failed_syncs` | count | Tentativi di sincronizzazione falliti di fila. Sopra 0 significa che la replica sta diventando obsoleta. |
| `pve_replication_duration_seconds` | secondi | Quanto è durata l'ultima sincronizzazione. |
| `pve_replication_last_sync_timestamp_seconds` | secondi | Ora Unix dell'ultima sincronizzazione **riuscita**. |
| `pve_replication_last_try_timestamp_seconds` | secondi | Ora Unix dell'ultimo **tentativo**. Se è più recente dell'ultima sincronizzazione, l'ultimo tentativo è fallito. |
| `pve_replication_next_sync_timestamp_seconds` | secondi | Ora Unix della prossima sincronizzazione pianificata. |
| `pve_replication_info` | count | Metadati del job – tipo, origine, destinazione, guest – nelle etichette. Sempre 1. |

## Criteri di monitoraggio

Un criterio confronta una delle query o formule del monitor con una soglia. I criteri di un monitor Proxmox non hanno un **Tipo di filtro**: ogni regola controlla il valore della metrica, con questi campi.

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

:::details Il cluster non è nell'elenco Proxmox Cluster
I cluster si registrano da soli a partire dai dati dell'agente. Verificate che l'agente sia in esecuzione e invii dati (vedete la [guida all'agente Proxmox](/docs/telemetry/proxmox)), e che `PROXMOX_CLUSTER_NAME` sia impostato.
:::

:::details Mancano le metriche dei guest
Le serie dei guest provengono dal collector di cluster dell'exporter, che la configurazione distribuita attiva con il parametro di raccolta `cluster=1`. Se avete cambiato la configurazione del collector, ripristinatela.
:::

:::details High Node CPU Usage non scatta mai
Il modello fa la media di `pve_cpu_usage_ratio` per `id`, quindi ogni nodo viene controllato separatamente. Se avete costruito una vostra query, raggruppatela per `id`: una media su tutti i nodi viene abbassata da quelli inattivi.
:::

:::details Node Offline continua a scattare per un nodo rimosso dal cluster
Con l'invio nativo di Proxmox VE, un nodo tolto dal cluster sembra uguale a uno andato giù: ha smesso di comunicare, quindi i nodi ancora vivi continuano a segnalarlo come giù. Aprite la pagina del nodo e fate clic su **Rimuovi nodo**: il nodo scompare e il suo avviso si risolve. Altrimenti resta Offline fino a 7 giorni. L'agente non ha questo problema: interroga il cluster, che non elenca più il nodo.
:::

:::details Mancano le metriche di backup o di replica
`pve_not_backed_up_*` proviene dal collector `backup-info` dell'exporter e `pve_replication_*` dal suo collector `replication`. Entrambi sono attivi per impostazione predefinita e coperti dalla configurazione distribuita: `cluster=1` una volta, e `node=1` per ogni nodo in `PVE_NODES`. Un nodo che manca in `PVE_NODES` non invia job di replica, né i suoi guest flag di avvio al boot, quindi **Guest Down** non scatta mai per loro. Se eseguite un vostro exporter, verificate di non averli disattivati. `pve_replication_*` esiste solo quando il cluster ha job di replica dello storage.
:::

:::details Contatori come pve_network_receive_bytes crescono soltanto
Le serie di I/O di rete e di disco sono contatori sull'intera vita, e i criteri confrontano valori grezzi: non esiste un operatore di tasso, e **Converti in tasso al secondo** nel costruttore di query cambia solo il grafico. Mostrateli come tasso, oppure avvisate sulla loro crescita con una formula, come una query **Massimo** meno una query **Minimo** dello stesso contatore.
:::

## Passaggi successivi

:::cards
- [Agent Proxmox](/docs/telemetry/proxmox): Installare l'agente, oppure configurare l'invio nativo.
- [Monitor Ceph](/docs/monitor/ceph-monitor): Sorvegliare lo storage Ceph dietro un cluster Proxmox.
- [Monitor VMware](/docs/monitor/vmware-monitor): Lo stesso tipo di monitor per vSphere.
- [Panoramica degli incidenti](/docs/incidents/index): Cosa succede dopo che un criterio ha dichiarato un incidente.
:::
