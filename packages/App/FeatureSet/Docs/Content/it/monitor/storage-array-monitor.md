# Monitor array di storage

Un monitor di array di storage osserva un array di storage e ti avvisa quando l'array genera un proprio avviso, esaurisce lo spazio, rallenta, perde hardware o un percorso verso un host, o resta indietro con la replica. Funziona con Pure Storage FlashArray, Pure Storage FlashBlade e NetApp ONTAP (Amazon FSx for NetApp ONTAP incluso), e legge le metriche raccolte dal OneUptime Storage Array Agent: le serie `purefa_*` e `purefb_*` di Pure, e le serie `netapp_*` che NetApp Harvest legge da un cluster ONTAP.

Funziona anche con Dell PowerStore (`dell.powerstore`), dalle serie `powerstore_*` di Dell.

Funziona anche con Dell PowerScale (`dell.powerscale`), dalle serie `powerscale_*` di Dell.

Funziona anche con HPE 3PAR / Primera / Alletra (`hpe.3par`), dalle serie `hpewsapi_*` di OneUptime lette tramite la Web Services API di HPE.

Funziona anche con HPE Alletra 6000 / Nimble (`hpe.nimble`), dalle serie `hpenimble_*` di OneUptime lette tramite la REST API di Nimble OS.

:::cards
- [Creare il monitor](#creare-un-monitor-di-array-di-storage): Sei passaggi nella dashboard.
- [Modelli](#modelli-di-avviso-predefiniti): Avvisi pronti, un incidente per volume, host, appliance o componente.
- [Come funzionano le serie di Pure](#come-sono-costruite-le-serie-di-pure): Un nome di metrica, molti valori. Quelle di ONTAP [hanno una sezione a parte](#come-sono-costruite-le-serie-di-ontap).
- [Metriche](#metriche-raccolte): Ogni serie su cui il monitor può generare avvisi.
:::

## Come funziona

Il OneUptime Storage Array Agent viene eseguito su una macchina che raggiunge l'interfaccia di gestione dell'array. Legge le metriche dell'array con un token API in sola lettura (quelle di un PowerScale via SNMP, con una community di sola lettura o un utente SNMPv3), le etichetta con il nome dell'array, `storage.array.name`, e la sua piattaforma, `storage.system`, e le invia a OneUptime tramite OTLP. I primi dati registrano l'array.

Un Dell PowerMax (`dell.powermax`) non ha bisogno di alcun agente: una sonda di OneUptime accede a Unisphere for PowerMax con un account in sola lettura ogni 5 minuti e invia allo stesso modo ogni array che gestisce, con il nome del suo Symmetrix ID finché non lo rinomini ([Dell PowerMax](/docs/telemetry/storage-arrays#dell-powermax)). HPE 3PAR / Primera / Alletra (`hpe.3par`) tramite WSAPI con un utente `browse` ([HPE 3PAR / Primera / Alletra](/docs/telemetry/storage-arrays#hpe-3par-primera-alletra)) e HPE Alletra 6000 / Nimble (`hpe.nimble`) tramite la REST API di Nimble OS con un utente `guest` ([HPE Alletra 6000 / Nimble](/docs/telemetry/storage-arrays#hpe-alletra-6000-nimble)) funzionano allo stesso modo.

Un monitor di array di storage è legato a un array. Ogni minuto esegue la sua query sulle metriche di quell'array e confronta il risultato con i suoi criteri.

```mermaid title="Da un array di storage a un incidente"
flowchart TB
    subgraph site["La tua rete"]
        direction LR
        array["FlashArray o FlashBlade"] --> agent["OneUptime Storage<br/>Array Agent"]
    end
    agent -->|"metriche purefa e purefb<br/>tramite OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"primi dati"| registered["Array registrato"]
    oneuptime --> monitor["Monitor array di storage"]
    monitor -->|"ogni minuto"| criteria{"Criteri soddisfatti?"}
    criteria -->|"sì"| incident["Incidente o avviso"]
    criteria -->|"no"| online["Monitor online"]
```

## Prima di iniziare

- **Installa lo Storage Array Agent** dove può raggiungere l'array tramite HTTPS, con il token API di un utente che ha il ruolo **readonly** dell'array. La [guida dello Storage Array Agent](/docs/telemetry/storage-arrays) copre l'utente, il token e l'installazione, tramite `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY`, `STORAGE_ARRAY_NAME`, e l'indirizzo e il token dell'array (`PURE_FA_ENDPOINT` e `PURE_FA_API_TOKEN`, oppure `PURE_FB_ENDPOINT` e `PURE_FB_API_TOKEN`), oppure per ONTAP l'indirizzo del cluster e un utente REST in sola lettura (`NETAPP_ONTAP_ENDPOINT`, `NETAPP_ONTAP_USERNAME` e `NETAPP_ONTAP_PASSWORD`).
- **Verifica che l'array sia registrato.** Compare in **Prodotti → Infrastruttura → Array di storage → Tutti gli array di storage**, con il nome dello `STORAGE_ARRAY_NAME` dell'agente, circa un minuto dopo la prima lettura.
- **Per un Dell PowerMax, HPE 3PAR / Primera / Alletra o HPE Alletra 6000 / Nimble**, connetti invece il server o l'array in **Prodotti → Infrastruttura → Array di storage → Connessioni**, come spiegano [Dell PowerMax](/docs/telemetry/storage-arrays#dell-powermax), [HPE 3PAR / Primera / Alletra](/docs/telemetry/storage-arrays#hpe-3par-primera-alletra) e [HPE Alletra 6000 / Nimble](/docs/telemetry/storage-arrays#hpe-alletra-6000-nimble).

## Creare un monitor di array di storage

:::steps
### Iniziare un nuovo monitor

Vai su **Monitor** e fai clic su **Crea monitor**.

### Scegliere Array di storage

In **Tipo di monitor**, fai clic su **Altri tipi di monitor** e scegli **Array di storage** sotto **Infrastruttura**, oppure digita `storage` nella casella di ricerca. Inserisci un **Nome** - viene usato nei titoli di incidenti e avvisi - e fai clic su **Avanti**.

### Scegliere l'array

In **Storage Array Monitor Configuration**, scegli l'array da **Array di storage**. Ogni array che ha inviato dati è nell'elenco. La sua piattaforma decide quali metriche e quali modelli offre il modulo. Una volta scelto, una riga sotto il campo dice se arrivano dati. **Aggiungi array di storage** apre i passi di configurazione con le tue chiavi già inserite, che attendono i primi dati.

### Scegliere cosa osservare

Un nuovo monitor parte da **Array Stopped Reporting**, in **Su cosa avvisare**. Per controllare altro:

- **Cambia** - scegli un altro [modello](#modelli-di-avviso-predefiniti). Imposta la metrica, i filtri sulle etichette, l'aggregazione, l'intervallo di tempo e le soglie, e sostituisce i criteri qui sotto con i propri. Puoi comunque cambiare l'**Intervallo di tempo**.
- **Custom Metric** (in **Altri campi**) - scegli una metrica da **Storage Array Metric**, poi imposta **Aggregazione** e **Intervallo di tempo**. I [filtri](#impostazioni-del-monitor) la restringono a un volume, un host, un pod, un componente, un file system o un bucket.
- **Avanzato** (in **Altri campi**) - costruisci tu query e formule in **Seleziona metriche**, per esempio la capacità usata come `purefa_array_space_bytes` filtrata su `space=capacity` meno la stessa metrica filtrata su `space=empty`. Usa **Raggruppa per** con l'etichetta di un oggetto per valutare ogni oggetto separatamente.

### Controllare i criteri

Apri ogni criterio in **Criteri** e controlla **Metrica**, **Aggregazione**, **Condizione** e **Soglia**. Un modello li compila. Con **Custom Metric** o **Avanzato**, il monitor parte con i [criteri predefiniti](#criteri-predefiniti), che notano solo una metrica che non invia dati, quindi imposta la tua soglia.

### Creare il monitor

Fai clic su **Crea monitor**. OneUptime apre la pagina del monitor e lo valuta ogni minuto. Gli incidenti e gli avvisi che genera compaiono anche nelle pagine **Incidenti** e **Avvisi** dell'array.
:::

> [!TIP]
> Per impostare più modelli in una volta, apri l'array da **Prodotti → Infrastruttura → Array di storage** e vai su **Raccomandazioni**. Scegli i modelli che vuoi, decidi chi viene avvisato, e OneUptime crea un monitor per ogni modello.

## Impostazioni del monitor

| Campo | Scheda | Cosa fa |
| --- | --- | --- |
| **Array di storage** | Tutte | Obbligatorio. Limita ogni query a `resource.storage.array.name`, così due array che hanno entrambi un volume chiamato `vol-01` non si mescolano mai. |
| **Volume** | Custom Metric, Avanzato | Un volume: su un FlashArray tramite l'etichetta `name`, come `vol-db-01` (un volume in un pod o in un gruppo di volumi si chiama `pod::volume` o `group/volume`); su ONTAP tramite l'etichetta `volume`, che due SVM possono condividere; su un PowerMax tramite l'etichetta `volume`, il suo ID di dispositivo, come `00847`; su HPE 3PAR / Primera / Alletra e HPE Alletra 6000 / Nimble tramite l'etichetta `volume`. |
| **Host** | Custom Metric, Avanzato | FlashArray, HPE 3PAR / Primera / Alletra e HPE Alletra 6000 / Nimble. Un host o gruppo initiator come lo conosce l'array, tramite l'etichetta `host`, come `esxi-01`. |
| **Pod** | Custom Metric, Avanzato | Solo FlashArray. Un pod ActiveCluster o ActiveDR, tramite l'etichetta `name`, oppure `local_pod` sulle serie dei collegamenti di replica. |
| **Componente hardware** | Custom Metric, Avanzato | Un componente hardware, come `CH0.BAY1` o `CT0`: l'etichetta `component_name` su un FlashArray, `name` su un FlashBlade, su ONTAP l'etichetta con cui lo identifica la sua serie (`node`, `disk`, `shelf` o `port`), e `component` su un PowerMax (un director come `FA-1D` o una porta come `FA-1D:4`), HPE 3PAR / Primera / Alletra (un nodo, un disco fisico o una porta `node:slot:port`) e HPE Alletra 6000 / Nimble (un controller, un disco fisico, uno shelf o una porta). Su un PowerScale, un nodo tramite l'etichetta `node`, come `ps-prod-2`. |
| **File system** | Custom Metric, Avanzato | FlashBlade e PowerScale. Un file system tramite l'etichetta `name` su un FlashBlade; una quota tramite l'etichetta `quota` su un PowerScale, come `/ifs/data/home`. |
| **Bucket** | Custom Metric, Avanzato | Solo FlashBlade. Un bucket di object storage, tramite l'etichetta `name`. |
| **Storage Array Metric** | Custom Metric | Una metrica del [catalogo](#metriche-raccolte). Il modulo aggiunge il filtro sull'etichetta che le dà il suo significato, e la raggruppa per l'oggetto che descrive, così ogni volume, host o componente viene valutato separatamente. |
| **Aggregazione** | Custom Metric | Come vengono combinati i campioni: **Media**, **Massimo**, **Minimo**, **Somma** o **Conteggio**. Parte dall'aggregazione abituale della metrica. |
| **Intervallo di tempo** | Tutte | La finestra mobile che la query legge, da **Past 1 Minute** a **Past 365 Days**. Un nuovo monitor parte da **Ultimi 5 minuti**; una metrica personalizzata di un file system o di un bucket da **Ultimi 15 minuti**; i modelli impostano la propria. |
| **Seleziona metriche** | Avanzato | Il generatore di query: **Metrica**, **Aggrega per**, **Filtra per attributi**, **Raggruppa per**, più **Aggiungi metrica** e **Aggiungi formula** per combinare le query. |

L'agente legge l'endpoint dell'array ogni 60 secondi, e volumi, host e pod ogni 2 minuti, quindi una finestra di 5 minuti contiene sempre un campione. Legge i file system e i bucket di un FlashBlade ogni 5 minuti, da qui i 15, e le directory di FlashArray ogni 30 minuti: dai a un monitor di directory una finestra di 60 minuti. Su ONTAP, Harvest legge le prestazioni del cluster ogni minuto e la sua configurazione, il suo stato e i suoi eventi EMS ogni 3 minuti, quindi una finestra di 5 minuti contiene sempre un campione. Interroga un cluster PowerScale e ciascuno dei suoi nodi ogni 60 secondi, e le sue quote ogni 5 minuti: dai a un monitor di quota una finestra di 15 minuti.

Legge un PowerStore ogni 5 minuti, e lo stato del suo cluster ogni 60 secondi: dai a un monitor PowerStore una finestra di 15 minuti.

## Come sono costruite le serie di Pure

Pure mette più valori su **un solo** nome di metrica e li distingue con un'etichetta:

- **`dimension`** sulle serie di prestazioni. `purefa_array_performance_latency_usec` porta la latenza di lettura (`usec_per_read_op`), la latenza di scrittura (`usec_per_write_op`), la latenza di scrittura in mirroring, e il tempo SAN, di coda, QoS e di servizio di ciascuna. Filtra sempre su una sola `dimension`: una media tra tutte mescola una latenza di lettura di 200 µs con un valore di coda.
- **`space`** sulle serie di capacità: `capacity`, `empty`, `snapshots`, `total_provisioned`, `total_physical`, `available_ratio` e altre.

Diverse serie portano il loro stato in un'**etichetta**, con un valore sempre pari a 1:

| Serie | Etichetta di stato | Una serie per |
| --- | --- | --- |
| `purefa_alerts_open` | `severity`, con `summary`, `code` e `component_type` | Avviso aperto |
| `purefa_hw_component_status` | `component_status` | Componente hardware |
| `purefa_host_connectivity_info` | `status`, con `details` | Host |
| `purefa_drive_capacity_bytes` | `component_status` (il valore è la capacità del disco) | Disco |

Una serie filtrata su uno stato negativo esiste solo finché qualcosa è in quello stato, quindi nessuna serie significa tutto in ordine. Per questo **Max sopra 0 scatta e 0 rientra** è la forma giusta per queste serie, ed è così che sono costruiti i modelli: i loro criteri di rientro contano una serie mancante come zero. Quando non resta alcuna serie, un modello di questo tipo rientra solo se `purefa_info`, `purefb_info` o `powermax_array_info` è arrivato nella stessa finestra, quindi un array che ha smesso di riferire non chiude nulla.

Le serie di un PowerMax contengono ciascuna un solo valore, da cui prendono il nome: `powermax_array_response_time_usec` distingue le letture dalle scritture con `operation`. Allo stesso modo, le sue serie di stato esistono solo finché qualcosa non va: `powermax_alert_open` finché Unisphere ha un avviso aperto, `powermax_director_offline` finché un director non è online, `powermax_port_offline` finché una porta da cui qualcuno dipende è inattiva, e `powermax_srdf_group_not_healthy` finché un gruppo SRDF è sospeso o offline.

Nei filtri del monitor e nelle chiavi di raggruppamento, gli attributi dell'agente iniziano con `resource.` (`resource.storage.array.name`, `resource.storage.system`), mentre le etichette proprie di Pure no (`name`, `host`, `component_name`, `dimension`, `space`, `severity`), e nemmeno quelle di PowerMax (`storage_group`, `volume`, `director`, `port_id`, `srdf_group`) o di PowerScale (`node`, `quota`, `drive`, `protocol`).

## Come sono fatte le serie di PowerStore

L'exporter di Dell scrive un valore per nome di metrica, quindi una serie PowerStore non ha bisogno di filtri sulle etichette. Le sue etichette indicano l'oggetto: `appliance_id` un'appliance, `name` un componente, un volume o un file system, e `volume_id`, `fc_port_id`, `eth_port_id`, `nas_id` o `volume_group_id` l'oggetto di una serie di prestazioni. Le sue serie di stato valgono 1 finché tutto va bene e 0 altrimenti, quindi i modelli scattano sotto 1. I suoi avvisi arrivano via syslog, e i loro modelli, monitor di log, sono elencati dopo la sua tabella qui sotto.

## Come sono costruite le serie di ONTAP

NetApp Harvest chiama ogni serie `netapp_<object>_<counter>` e identifica l'oggetto con le sue etichette: un volume con `volume` all'interno della sua `svm`, un aggregato con `aggr`, una LUN con `lun` all'interno del suo `volume` e della sua `svm`, un nodo con `node`, un disco con `disk`, uno shelf con `shelf`, una relazione SnapMirror con `destination_location`. Le latenze sono microsecondi per operazione, `_ops` operazioni al secondo, `_data` byte al secondo.

Gli stati di ONTAP arrivano in tre modi:

| Serie | Stato | Una serie per |
| --- | --- | --- |
| `netapp_*_new_status` | 1 integro, online, attivo o in esecuzione, 0 altrimenti | Oggetto, a ogni interrogazione |
| `netapp_health_*_alerts` | Valore 1, con `severity` (`error` o `warning`) e il motivo nelle sue etichette | Problema aperto: un disco rotto, un guasto di uno shelf, un nodo che non può eseguire il takeover del suo partner, una porta inattiva, un avviso di integrità del sistema |
| `netapp_ems_events` | Valore 1, con `message`, `severity` e i parametri dell'evento | Evento EMS, per l'unica interrogazione che lo ha raccolto; quando un evento accoppiato si risolve, viene esportato ancora una volta come 0 |

Uno stato come numero scatta quando ogni lettura della finestra è sotto 1, e rientra non appena una lettura torna a 1. Un problema aperto scatta finché la sua serie è presente e rientra non appena scompare, purché `netapp_cluster_new_status` continui ad arrivare, così un agente fermo non chiude nulla. Un evento EMS scatta alla sua unica lettura e resta aperto finché è nell'ora del modello; rientra quando passa un'ora senza un altro.

## Modelli di avviso predefiniti

OneUptime fornisce 122 modelli — 12 per FlashArray, 8 per FlashBlade, 16 per PowerStore, 31 per ONTAP, 13 per PowerMax, 13 per PowerScale, 15 per 3PAR / Primera / Alletra e 14 per Alletra 6000 / Nimble — e l'elenco di **Su cosa avvisare** offre quelli per la piattaforma dell'array. Ognuno costruisce un monitor completo: la query della metrica, i suoi filtri sulle etichette, un raggruppamento sull'etichetta propria dell'oggetto, un criterio che scatta e uno che rientra. Le soglie sono punti di partenza che puoi modificare.

Un criterio scatta solo quando la condizione vale per **ogni** valore della sua finestra, tranne quello di un modello EMS di ONTAP: Harvest esporta un evento per una sola interrogazione, quindi basta una lettura. Un monitor scattato su una soglia di capacità, latenza, ritardo o rapporto rientra solo il 10 % oltre di essa, così un valore che oscila attorno alla soglia non va avanti e indietro. I modelli di avvisi, hardware e connettività scattano quando uno stato si è visto per tutta la loro finestra di 5 minuti, e rientrano circa 5 minuti dopo che è scomparso.

### FlashArray

| Modello                        | Categoria    | Gravità  | Osserva                                                                                         | Scatta quando                                                                                                                                    |
| ------------------------------ | ------------ | -------- | ----------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| Array Stopped Reporting        | Disponibilità | Critico  | `purefa_info`, Count, ultimi 10 minuti                                                          | Nessun dato per tutta la finestra — lo Storage Array Agent si è fermato, ha perso la connessione a OneUptime o si è visto revocare il token, oppure l'array ha smesso di rispondergli; rientra quando i dati tornano ad arrivare |
| Critical Array Alert           | Salute dell'array | Critico  | `purefa_alerts_open` filtrata su `severity=critical`, Max per `summary`, ultimi 5 minuti        | > 0 — l'array ha un avviso critico aperto (un componente guasto, un'emergenza di capacità, un errore di replica). Un incidente per avviso; rientra quando l'avviso si chiude |
| Warning Array Alert            | Salute dell'array | Avviso  | `purefa_alerts_open` filtrata su `severity=warning`, Max per `summary`, ultimi 5 minuti         | > 0 — l'array ha un avviso di livello warning aperto. Un incidente per avviso; rientra quando l'avviso si chiude                                 |
| Capacity Above 80%             | Capacità     | Avviso  | `purefa_array_space_utilization`, Max, ultimi 15 minuti                                         | > 80 — la prima soglia di capacità di Pure stessa; rientra a ≤ 72                                                                                |
| Capacity Above 90%             | Capacità     | Critico  | `purefa_array_space_utilization`, Max, ultimi 5 minuti                                          | > 90 — l'array è vicino a rifiutare le scritture; rientra a ≤ 81                                                                                 |
| High Read Latency              | Prestazioni  | Avviso  | `purefa_array_performance_latency_usec` filtrata su `dimension=usec_per_read_op`, Avg, ultimi 10 minuti  | > 5000 µs (5 ms) — le letture di un FlashArray di norma si completano ben sotto 1 ms; rientra a ≤ 4500                                  |
| High Write Latency             | Prestazioni  | Avviso  | `purefa_array_performance_latency_usec` filtrata su `dimension=usec_per_write_op`, Avg, ultimi 10 minuti | > 5000 µs (5 ms); rientra a ≤ 4500                                                                                                     |
| Hardware Component Failed      | Hardware     | Critico  | `purefa_hw_component_status` filtrata su `component_status=critical`, Max per `component_name`, ultimi 5 minuti | > 0 — un controller, un alimentatore, una ventola, un alloggiamento o una porta è critico e la ridondanza è persa. Un incidente per componente; rientra quando segnala ok |
| Hardware Component Degraded    | Hardware     | Avviso  | `purefa_hw_component_status` filtrata su `component_status=degraded`, Max per `component_name`, ultimi 5 minuti | > 0 — un componente è degradato. Un incidente per componente; rientra quando segnala ok                                          |
| Drive Failed                   | Hardware     | Critico  | `purefa_drive_capacity_bytes` filtrata su `component_status=failed`, Max per `component_name`, ultimi 5 minuti | > 0 — un modulo DirectFlash o un SSD si è guastato e l'array ricostruisce sugli altri. Un incidente per disco; rientra quando viene sostituito |
| Host Lost Redundant Paths      | Host         | Avviso  | `purefa_host_connectivity_info` filtrata su `status=critical`, Max per `host`, ultimi 5 minuti  | > 0 — l'host raggiunge l'array tramite un solo controller o nessuno; un failover del controller metterebbe offline il suo storage. Un incidente per host; rientra quando i suoi percorsi tornano |
| Replication Lag Above 1 Minute | Replica  | Avviso  | `purefa_pod_replica_links_lag_max_msec`, Max per `local_pod`, ultimi 10 minuti                  | > 60000 ms (60 s) — un failover adesso perderebbe più scritture recenti del previsto. Un incidente per pod; rientra a ≤ 54000                     |

### FlashBlade

| Modello                      | Categoria    | Gravità  | Osserva                                                                                                        | Scatta quando                                                                                                       |
| ---------------------------- | ------------ | -------- | -------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| Array Stopped Reporting      | Disponibilità | Critico  | `purefb_info`, Count, ultimi 10 minuti                                                                         | Nessun dato per tutta la finestra — l'agente, il suo exporter o il FlashBlade ha smesso di rispondere; rientra quando i dati tornano ad arrivare |
| Critical Array Alert         | Salute dell'array | Critico  | `purefb_alerts_open` filtrata su `severity=critical`, Max per `summary`, ultimi 5 minuti                       | > 0 — il FlashBlade ha un avviso critico aperto. Un incidente per avviso; rientra quando l'avviso si chiude         |
| Warning Array Alert          | Salute dell'array | Avviso  | `purefb_alerts_open` filtrata su `severity=warning`, Max per `summary`, ultimi 5 minuti                        | > 0 — il FlashBlade ha un avviso di livello warning aperto. Un incidente per avviso; rientra quando l'avviso si chiude |
| Capacity Above 80%           | Capacità     | Avviso  | `purefb_array_space_utilization` filtrata su `type=array`, Max, ultimi 15 minuti                               | > 80; rientra a ≤ 72                                                                                                |
| Capacity Above 90%           | Capacità     | Critico  | `purefb_array_space_utilization` filtrata su `type=array`, Max, ultimi 5 minuti                                | > 90 — quando si riempie, le scritture falliscono per ogni client; rientra a ≤ 81                                   |
| Hardware Component Unhealthy | Hardware     | Critico  | `purefb_hardware_health`, Min per `name`, ultimi 5 minuti                                                      | < 1 — un blade, un modulo fabric, un alimentatore o una ventola non è in salute (uno slot inutilizzato segnala 2). Un incidente per componente; rientra a ≥ 1 |
| High Read Latency            | Prestazioni  | Avviso  | `purefb_array_performance_latency_usec` filtrata su `dimension=usec_per_read_op` e `protocol=all`, Avg, ultimi 10 minuti | > 10000 µs (10 ms) su tutti i protocolli; rientra a ≤ 9000                                             |
| File System Near Full        | File system | Avviso  | `purefb_file_systems_space_bytes` filtrata su `space=available_ratio`, Min per `name`, ultimi 15 minuti        | < 0.1 — resta meno del 10 % della dimensione assegnata di un file system. Un incidente per file system; rientra a ≥ 0.11 |

### PowerStore

| Modello                      | Categoria    | Gravità  | Osserva                                                                                                        | Scatta quando                                                                                                       |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Disponibilità | Critico | `powerstore_cluster`, Count, ultimi 10 minuti | Nessun dato per tutta la finestra — l'agente, l'exporter di Dell o il cluster ha smesso di rispondere; rientra quando tornano ad arrivare dati |
| Capacity Above 80% | Capacità | Avviso | `powerstore_cap_physical_used_percent`, Max per `appliance_id`, ultimi 15 minuti | > 80 — la capacità di un'appliance si sta riempiendo; rientra a ≤ 72 |
| Capacity Above 90% | Capacità | Critico | `powerstore_cap_physical_used_percent`, Max per `appliance_id`, ultimi 15 minuti | > 90 — un'appliance sta per rifiutare le scritture; rientra a ≤ 81 |
| High Read Latency | Prestazioni | Avviso | `powerstore_perf_avg_read_latency`, Avg per `appliance_id`, ultimi 15 minuti | > 5000 µs (5 ms); rientra a ≤ 4500 |
| High Write Latency | Prestazioni | Avviso | `powerstore_perf_avg_write_latency`, Avg per `appliance_id`, ultimi 15 minuti | > 5000 µs (5 ms); rientra a ≤ 4500 |
| Drive Failed | Hardware | Critico | `powerstore_hardware_drive_state`, Min per `name`, ultimi 10 minuti | < 1 — un'unità si è guastata o è stata rimossa; rientra a ≥ 1 |
| Node Unhealthy | Hardware | Critico | `powerstore_hardware_node_state`, Min per `name`, ultimi 10 minuti | < 1 — un nodo non è Healthy; rientra a ≥ 1 |
| Power Supply Unhealthy | Hardware | Avviso | `powerstore_hardware_power_supply_state`, Min per `name`, ultimi 10 minuti | < 1 — un alimentatore si è guastato o ha perso corrente; rientra a ≥ 1 |
| Fan Unhealthy | Hardware | Avviso | `powerstore_hardware_fan_state`, Min per `name`, ultimi 10 minuti | < 1 — una ventola si è guastata; rientra a ≥ 1 |
| Battery Unhealthy | Hardware | Avviso | `powerstore_hardware_battery_state`, Min per `name`, ultimi 10 minuti | < 1 — un modulo batteria di backup è guasto; rientra a ≥ 1 |
| Drive Wearing Out | Hardware | Avviso | `powerstore_wear_metrics_by_drive`, Min per `name`, ultimi 15 minuti | < 10 — a un'unità resta meno del 10% della sua durata; rientra a ≥ 11 |
| NAS Server Not Started | File system | Avviso | `powerstore_nas_server_operational_status`, Max per `name`, ultimi 10 minuti | < 1 — un server NAS è fermo o degradato; rientra a ≥ 1 |
| Volume Not Ready | Salute dell'array | Avviso | `powerstore_volume_state`, Max per `name`, ultimi 15 minuti | < 1 — un volume è offline; rientra a ≥ 1 |
| File System Near Full | File system | Avviso | `powerstore_filesystem_logical_used_percent`, Max per `name`, ultimi 15 minuti | > 90 — un file system è quasi pieno; rientra a ≤ 81 |
| Cluster Not Configured | Salute dell'array | Avviso | `powerstore_cluster`, Max, ultimi 10 minuti | < 1 — il cluster non è Configured; rientra a ≥ 1 |
| Metro Witness Not Connected | Replica | Avviso | `powerstore_metro_witness_status`, Min per `name`, ultimi 10 minuti | > 0 — un witness Metro non è connesso; rientra quando torna OK |

### Avvisi PowerStore, via syslog

Gli avvisi di un PowerStore arrivano come log, quindi i loro modelli sono monitor di tipo **Log**, offerti nella pagina **Raccomandazioni** dell'array sotto **Avvisi dell'array**. Ognuno apre un avviso per ogni avviso PowerStore, raggruppato per `powerstore.resource.name` e `powerstore.alert.id`, e lo risolve quando il PowerStore annulla quell'avviso:

| Modello | Gravità | Si apre su una riga con | Si risolve su |
| --- | --- | --- | --- |
| Critical Array Alert | Critico | `powerstore.alert.severity=Critical` | `powerstore.alert.state=Cleared` |
| Major Array Alert | Avviso | `powerstore.alert.severity=Major` | `powerstore.alert.state=Cleared` |
| Port Link Down | Avviso | `powerstore.event.code=0x00307404` | `powerstore.alert.state=Cleared` |

### ONTAP

| Modello | Categoria | Gravità | Osserva | Scatta quando |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Disponibilità | Critico | `netapp_cluster_new_status`, Count, ultimi 10 minuti | Nessun dato per tutta la finestra — l'agente o Harvest si è fermato, oppure il cluster ha smesso di rispondere a Harvest; rientra quando i dati tornano ad arrivare |
| Cluster Not Healthy | Salute dell'array | Avviso | `netapp_cluster_new_status`, Min, ultimi 10 minuti | < 1 — ONTAP segnala il cluster come non integro; rientra a ≥ 1 |
| System Health Alert | Salute dell'array | Avviso | `netapp_health_support_alerts`, Max per `name`, ultimi 5 minuti | > 0 — il monitor di integrità del sistema di ONTAP ha generato un avviso (un percorso mancante verso uno shelf, un problema di connettività di un nodo). Un incidente per avviso; rientra quando ONTAP lo risolve |
| Emergency EMS Event | Salute dell'array | Critico | `netapp_ems_events` filtrata su `severity=emergency`, Max per `message`, ultima 1 ora, qualsiasi lettura | > 0 — ONTAP ha registrato un evento di emergenza. Un incidente per evento; rientra quando passa un'ora senza un altro |
| Alert EMS Event | Salute dell'array | Critico | `netapp_ems_events` filtrata su `severity=alert`, Max per `message`, ultima 1 ora, qualsiasi lettura | > 0 — ONTAP ha registrato un evento di allerta (una ventola guasta); rientra quando passa un'ora senza un altro |
| Disk Out of Service | Hardware | Avviso | `netapp_ems_events` filtrata su `message=disk.outOfService`, Max per `disk`, ultima 1 ora, qualsiasi lettura | > 0 — ONTAP ha messo un disco fuori servizio; rientra quando passa un'ora senza un altro |
| Node Panic | Hardware | Critico | `netapp_ems_events` filtrata su `message=sk.panic`, Max per `node`, ultima 1 ora, qualsiasi lettura | > 0 — un nodo è andato in panic e si è riavviato, e il suo partner ha eseguito il takeover del suo storage; rientra quando passa un'ora senza un altro |
| Aggregate Above 80% | Capacità | Avviso | `netapp_aggr_space_used_percent`, Max per `aggr`, ultimi 15 minuti | > 80; rientra a ≤ 72 |
| Aggregate Above 90% | Capacità | Critico | `netapp_aggr_space_used_percent`, Max per `aggr`, ultimi 5 minuti | > 90 — i volumi che contiene non possono più crescere; rientra a ≤ 81 |
| Volume Above 90% | Capacità | Avviso | `netapp_volume_size_used_percent`, Max per `volume` e `svm`, ultimi 15 minuti | > 90; rientra a ≤ 81 |
| Volume Above 98% | Capacità | Critico | `netapp_volume_size_used_percent`, Max per `volume` e `svm`, ultimi 5 minuti | > 98 — i client ricevono errori di spazio esaurito, e una LUN che contiene può andare offline; rientra a ≤ 88.2 |
| High Read Latency | Prestazioni | Avviso | `netapp_cluster_read_latency`, Avg, ultimi 15 minuti | > 10000 µs (10 ms); rientra a ≤ 9000 |
| High Write Latency | Prestazioni | Avviso | `netapp_cluster_write_latency`, Avg, ultimi 15 minuti | > 10000 µs (10 ms); rientra a ≤ 9000 |
| Volume Latency Above 20 ms | Prestazioni | Avviso | `netapp_volume_read_latency`, Avg per `volume` e `svm`, ultimi 15 minuti | > 20000 µs; rientra a ≤ 18000 |
| Node Not Healthy | Hardware | Critico | `netapp_node_new_status`, Min per `node`, ultimi 10 minuti | < 1 — ONTAP segnala il nodo come non integro; rientra a ≥ 1 |
| Takeover Not Possible | Hardware | Critico | `netapp_health_ha_alerts`, Max per `node`, ultimi 5 minuti | > 0 — un nodo non può eseguire il takeover del suo partner HA, quindi un guasto metterebbe offline lo storage di quel partner; rientra quando torna a poterlo fare |
| Disk Failed | Hardware | Critico | `netapp_health_disk_alerts` filtrata su `container_type=broken`, Max per `disk`, ultimi 5 minuti | > 0 — un disco è rotto; rientra quando viene sostituito |
| Shelf Fault | Hardware | Critico | `netapp_health_shelf_alerts` filtrata su `severity=error`, Max per `shelf`, ultimi 5 minuti | > 0 — ONTAP segnala un errore su uno shelf di dischi (un alimentatore, un modulo, un percorso); rientra quando ONTAP lo risolve |
| Node Fan Failed | Hardware | Avviso | `netapp_node_failed_fan`, Max per `node`, ultimi 10 minuti | > 0 ventole guaste; rientra a ≤ 0 |
| Node Power Supply Failed | Hardware | Critico | `netapp_node_failed_power`, Max per `node`, ultimi 10 minuti | > 0 alimentatori guasti; rientra a ≤ 0 |
| Shelf Power Supply Failed | Hardware | Critico | `netapp_shelf_psu_status`, Min per `shelf`, ultimi 10 minuti | < 1 — un alimentatore di uno shelf non è in stato normale; rientra a ≥ 1 |
| Shelf Fan Failed | Hardware | Avviso | `netapp_shelf_fan_status`, Min per `shelf`, ultimi 10 minuti | < 1 — una ventola di uno shelf non è in stato normale; rientra a ≥ 1 |
| Ethernet Port Down | Hardware | Avviso | `netapp_health_network_ethernet_port_alerts`, Max per `port` e `node`, ultimi 5 minuti | > 0 — una porta Ethernet abilitata è inattiva; rientra quando il suo collegamento torna attivo |
| FC Port Link Failures | Hardware | Avviso | `netapp_fcp_link_failure`, Max per `port` e `node`, ultimi 15 minuti | > 0 — il collegamento di una porta Fibre Channel si è interrotto nella finestra; rientra a ≤ 0 |
| SnapMirror Behind Schedule | Replica | Avviso | `netapp_snapmirror_lag_time` diviso per `netapp_snapmirror_schedule_seconds`, Max per `destination_location`, ultimi 15 minuti | > 1.5 — il ritardo di una relazione supera una volta e mezza l'intervallo della sua pianificazione (per una oraria, 90 minuti); rientra a ≤ 1.35 |
| SnapMirror Relationship Unhealthy | Replica | Critico | `netapp_snapmirror_labels` filtrata su `healthy=false`, Max per `destination_location`, ultimi 5 minuti | > 0 — ONTAP segnala la relazione come non integra, con il motivo nella sua etichetta `unhealthy_reason`; rientra quando ONTAP la segnala come integra |
| SnapMirror Lag Above 1 Day | Replica | Avviso | `netapp_snapmirror_lag_time`, Max per `destination_location`, ultimi 15 minuti | > 86400 s, qualunque sia la sua pianificazione; rientra a ≤ 77760 |
| Aggregate Offline | Disponibilità | Critico | `netapp_aggr_new_status`, Min per `aggr`, ultimi 10 minuti | < 1 — un aggregato non è online, quindi nessuno dei suoi volumi è raggiungibile; rientra a ≥ 1 |
| Volume Offline | Disponibilità | Avviso | `netapp_volume_new_status`, Min per `volume` e `svm`, ultimi 10 minuti | < 1 — un volume non è online; rientra a ≥ 1 |
| LUN Offline | Disponibilità | Critico | `netapp_lun_new_status`, Min per `lun`, `volume` e `svm`, ultimi 10 minuti | < 1 — una LUN non è online, e i suoi host hanno perso il disco; rientra a ≥ 1 |
| SVM Stopped | Disponibilità | Avviso | `netapp_svm_labels` filtrata su `state=stopped` e `type=data`, Max per `svm`, ultimi 10 minuti | > 0 — una SVM di dati è arrestata; rientra quando torna in esecuzione. Le SVM che ONTAP tiene per sé non vengono mai osservate |

### PowerMax

| Modello | Categoria | Gravità | Osserva | Scatta quando |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Disponibilità | Critico | `powermax_array_info`, Count, ultimi 10 minuti | Nessun dato per tutta la finestra — la sonda ha smesso di raccogliere l'array: la sua connessione non riesce (la sua pagina in **Connessioni** spiega perché), la sonda è disconnessa, oppure Unisphere non gestisce più l'array; rientra quando i dati tornano ad arrivare |
| Critical Unisphere Alert | Salute dell'array | Critico | `powermax_alert_open` filtrata su `severity=critical`, Max per `description`, ultimi 10 minuti | > 0 — Unisphere ha un avviso aperto di gravità Critical o Fatal per l'array. Un incidente per avviso; rientra quando l'avviso viene riconosciuto o cancellato in Unisphere |
| Warning Unisphere Alert | Salute dell'array | Avviso | `powermax_alert_open` filtrata su `severity=warning`, Max per `description`, ultimi 10 minuti | > 0 — Unisphere ha un avviso aperto di gravità Warning o Minor. Un incidente per avviso; rientra quando l'avviso viene riconosciuto o cancellato |
| Performance Collection Off | Salute dell'array | Avviso | `powermax_array_performance_collection`, Min, ultimi 15 minuti | < 1 — Unisphere non raccoglie le prestazioni a 5 minuti dell'array, quindi nessun tempo di risposta, IOPS o throughput finisce nei grafici o negli avvisi; rientra a ≥ 1 |
| Storage Resource Pool Above 80% | Capacità | Avviso | `powermax_srp_capacity_used_percent`, Max per `srp`, ultimi 15 minuti | > 80 — i gruppi di storage del pool smettono di accettare nuove scritture quando si riempie. Un incidente per pool; rientra a ≤ 72 |
| Storage Resource Pool Above 90% | Capacità | Critico | `powermax_srp_capacity_used_percent`, Max per `srp`, ultimi 15 minuti | > 90 — le scritture sui suoi gruppi di storage falliscono appena è pieno. Un incidente per pool; rientra a ≤ 81 |
| Storage Group Response Time Above 5 ms | Prestazioni | Avviso | `powermax_storage_group_response_time_usec`, Avg per `storage_group`, ultimi 15 minuti | > 5000 µs (5 ms) — un PowerMax di norma risponde ben sotto il millisecondo. Un incidente per gruppo di storage; rientra a ≤ 4500 |
| High Read Response Time | Prestazioni | Avviso | `powermax_array_response_time_usec` filtrata su `operation=read`, Avg, ultimi 15 minuti | > 3000 µs (3 ms); rientra a ≤ 2700 |
| High Write Response Time | Prestazioni | Avviso | `powermax_array_response_time_usec` filtrata su `operation=write`, Avg, ultimi 15 minuti | > 3000 µs (3 ms) — l'SRDF sincrono aggiunge a ogni scrittura il viaggio di andata e ritorno verso l'array remoto; rientra a ≤ 2700 |
| Director Not Online | Hardware | Critico | `powermax_director_offline`, Max per `component`, ultimi 10 minuti | > 0 — un director non è online e l'array funziona con gli altri. Un incidente per director; rientra quando torna online |
| Port Down | Hardware | Avviso | `powermax_port_offline`, Max per `component`, ultimi 10 minuti | > 0 — una porta di un port group, di una masking view o di un gruppo SRDF non è attiva. Un incidente per porta; rientra quando torna attiva |
| SRDF Group Suspended or Offline | Replica | Critico | `powermax_srdf_group_not_healthy`, Max per `srdf_group`, ultimi 10 minuti | > 0 — il collegamento del gruppo è offline oppure le sue coppie sono sospese, divise o in failover, quindi la copia remota non viene mantenuta aggiornata. Un incidente per gruppo; rientra quando torna sincronizzato |
| SRDF/A Lag Above 2 Minutes | Replica | Avviso | `powermax_srdf_group_lag_seconds`, Avg per `srdf_group`, ultimi 15 minuti | > 120 (2 minuti) — un failover adesso perderebbe più scritture recenti del previsto. Un incidente per gruppo; rientra a ≤ 108 |

### PowerScale

| Modello | Categoria | Gravità | Osserva | Scatta quando |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Disponibilità | Critico | `powerscale_cluster_health`, Count, ultimi 10 minuti | Nessun dato per tutta la finestra — lo Storage Array Agent si è fermato, ha perso la connessione a OneUptime o si è visto revocare il token, oppure il cluster ha smesso di rispondere alle sue interrogazioni; rientra quando i dati tornano ad arrivare |
| Cluster Needs Attention | Salute dell'array | Avviso | `powerscale_cluster_health`, Max, ultimi 5 minuti | > 0 — OneFS segnala che il cluster richiede attenzione, è fuori servizio o non è valido, e `isi event groups list` dice perché; rientra a ≤ 0 |
| Cluster Down | Salute dell'array | Critico | `powerscale_cluster_health`, Max, ultimi 5 minuti | ≥ 2 — OneFS segnala il cluster fuori servizio o non valido; rientra a < 2 |
| Node Offline | Hardware | Critico | `powerscale_cluster_offline_nodes`, Max, ultimi 5 minuti | > 0 — un nodo del cluster è offline, e `offline_nodes` indica quale; rientra a ≤ 0 |
| Node Needs Attention | Hardware | Avviso | `powerscale_node_health`, Max per `node`, ultimi 5 minuti | > 0 — un nodo segnala che richiede attenzione, è fuori servizio o non è valido. Un incidente per nodo; rientra a ≤ 0 |
| Node Read-Only | Hardware | Avviso | `powerscale_node_read_only`, Max per `node`, ultimi 5 minuti | > 0 — un nodo è in modalità di sola lettura, e i client collegati non possono scrivere. Un incidente per nodo; rientra a ≤ 0 |
| Drive Failed | Hardware | Critico | `powerscale_drive_size_bytes` filtrata su `status=DEAD`, Count per `drive`, ultimi 5 minuti | > 0 — un disco è morto, e OneFS protegge di nuovo i suoi dati sugli altri. Un incidente per disco; rientra quando segnala un altro stato |
| Drive Smartfailed | Hardware | Avviso | `powerscale_drive_size_bytes` filtrata su `status=SMARTFAIL`, Count per `drive`, ultimi 5 minuti | > 0 — OneFS sta spostando i dati di un disco in avaria prima che venga sostituito. Un incidente per disco; rientra quando segnala un altro stato |
| Capacity Above 80% | Capacità | Avviso | `powerscale_ifs_used_percent`, Max, ultimi 15 minuti | > 80, contando lo spazio riservato ai virtual hot spare; rientra a ≤ 72 |
| Capacity Above 90% | Capacità | Critico | `powerscale_ifs_used_percent`, Max, ultimi 5 minuti | > 90 — il cluster è vicino a rifiutare le scritture; rientra a ≤ 81 |
| Quota Near Its Limit | Capacità | Avviso | `powerscale_quota_used_percent`, Max per `quota`, ultimi 15 minuti | > 90 del suo limite rigido, o del suo limite flessibile quando non ne ha uno. Un incidente per quota; rientra a ≤ 81 |
| Quota Full | Capacità | Critico | `powerscale_quota_used_percent`, Max per `quota`, ultimi 15 minuti | ≥ 100 — le scritture sotto il percorso della quota falliscono a un limite rigido. Un incidente per quota; rientra a < 90 |
| High Protocol Latency | Prestazioni | Avviso | `powerscale_protocol_latency_microseconds`, Max per `protocol`, ultimi 10 minuti | > 20000 µs (20 ms) sul nodo più lento. Un incidente per protocollo; rientra a ≤ 18000 |

### 3PAR / Primera / Alletra

| Modello | Categoria | Gravità | Osserva | Scatta quando |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Disponibilità | Critico | `hpewsapi_array_info`, Count, ultimi 10 minuti | Nessun dato per tutta la finestra — la sonda ha smesso di raccogliere l'array: la sua connessione non riesce (la sua pagina in **Connessioni** spiega perché), la sonda è disconnessa, oppure WSAPI ha smesso di rispondere; rientra quando i dati tornano ad arrivare |
| Critical HPE Array Alert | Salute dell'array | Critico | `hpewsapi_alert_open` filtrata su `severity=critical`, Max per `description`, ultimi 10 minuti | > 0 — l'array ha un avviso aperto non riconosciuto di gravità Fatal, Critical o Major. Un incidente per avviso; rientra quando l'avviso viene risolto o riconosciuto |
| Warning HPE Array Alert | Salute dell'array | Avviso | `hpewsapi_alert_open` filtrata su `severity=warning`, Max per `description`, ultimi 10 minuti | > 0 — l'array ha un avviso aperto non riconosciuto di gravità Minor o Degraded. Un incidente per avviso; rientra quando l'avviso viene risolto o riconosciuto |
| Controller Node Offline | Hardware | Critico | `hpewsapi_node_offline`, Max per `component`, ultimi 10 minuti | > 0 — un nodo controller è offline, degradato o guasto, eliminando la ridondanza della cache e i percorsi host su quel nodo. Un incidente per nodo controller; rientra quando il nodo torna online |
| Physical Drive Failed or Degraded | Hardware | Critico | `hpewsapi_disk_unhealthy`, Max per `component`, ultimi 10 minuti | > 0 — un disco fisico è degradato o guasto. Un incidente per disco; rientra quando il disco torna normale |
| Port Down | Hardware | Avviso | `hpewsapi_port_offline`, Max per `component`, ultimi 10 minuti | > 0 — una porta host, disco o Remote Copy configurata non è pronta. Le porte libere sono ignorate. Un incidente per porta; rientra quando la porta torna pronta |
| CPG Degraded or Failed | Salute dell'array | Critico | `hpewsapi_cpg_not_normal`, Max per `cpg`, ultimi 10 minuti | > 0 — un Common Provisioning Group è degradato o guasto. Un incidente per CPG; rientra quando segnala uno stato normale |
| Array Capacity Above 80% | Capacità | Avviso | `hpewsapi_array_capacity_used_percent`, Max, ultimi 15 minuti | > 80 — l'array si sta riempiendo su tutti i livelli di dischi; rientra a ≤ 72 |
| Array Capacity Above 90% | Capacità | Critico | `hpewsapi_array_capacity_used_percent`, Max, ultimi 15 minuti | > 90 — i volumi thin smettono di accettare scritture quando si esauriscono i chunklet liberi; rientra a ≤ 81 |
| Failed Physical Capacity Detected | Hardware | Critico | `hpewsapi_array_capacity_failed_bytes`, Max, ultimi 10 minuti | > 0 — l'array segnala capacità non disponibile a causa di dischi o chunklet guasti; rientra a ≤ 0 |
| CPG Growth Limit Above 80% | Capacità | Avviso | `hpewsapi_cpg_capacity_used_percent`, Max per `cpg`, ultimi 15 minuti | > 80 — un Common Provisioning Group ha utilizzato più dell'80% del proprio limite di crescita. Un incidente per CPG; rientra a ≤ 72 |
| Remote Copy Group Not Replicating | Replica | Critico | `hpewsapi_rcg_not_healthy`, Max per `rcg`, ultimi 10 minuti | > 0 — un gruppo Remote Copy è fermo, in failsafe, in registrazione, non sincronizzato o obsoleto. Un incidente per gruppo; rientra quando la replica torna integra |
| High Read Latency | Prestazioni | Avviso | `hpewsapi_array_latency_usec` filtrata su `operation=read`, Avg, ultimi 15 minuti | > 5000 µs (5 ms) — le letture host superano in media 5 ms sull'array; rientra a ≤ 4500 |
| High Write Latency | Prestazioni | Avviso | `hpewsapi_array_latency_usec` filtrata su `operation=write`, Avg, ultimi 15 minuti | > 5000 µs (5 ms) — le scritture host superano in media 5 ms sull'array; rientra a ≤ 4500 |
| High Controller CPU Utilization | Prestazioni | Avviso | `hpewsapi_array_cpu_busy_percent`, Avg, ultimi 15 minuti | > 85 — il picco di utilizzo CPU del nodo controller resta sopra l'85% di occupazione; rientra a ≤ 76.5 |

### Alletra 6000 / Nimble

| Modello | Categoria | Gravità | Osserva | Scatta quando |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Disponibilità | Critico | `hpenimble_array_info`, Count, ultimi 10 minuti | Nessun dato per tutta la finestra — la sonda ha smesso di raccogliere il gruppo di array: la sua connessione non riesce (la sua pagina in **Connessioni** spiega perché), la sonda è disconnessa, oppure la porta 5392 ha smesso di rispondere; rientra quando i dati tornano ad arrivare |
| Critical Nimble Alarm | Salute dell'array | Critico | `hpenimble_alarm_open` filtrata su `severity=critical`, Max per `description`, ultimi 10 minuti | > 0 — il gruppo di array ha un allarme critico aperto non riconosciuto. Un incidente per allarme; rientra quando l'allarme viene riconosciuto o chiuso |
| Warning Nimble Alarm | Salute dell'array | Avviso | `hpenimble_alarm_open` filtrata su `severity=warning`, Max per `description`, ultimi 10 minuti | > 0 — il gruppo di array ha un allarme di avviso aperto non riconosciuto. Un incidente per allarme; rientra quando l'allarme viene riconosciuto o chiuso |
| Controller Unhealthy | Hardware | Critico | `hpenimble_controller_unhealthy`, Max per `component`, ultimi 10 minuti | > 0 — un controller segnala uno stato degradato o guasto, oppure un problema di alimentazione, ventola, temperatura o NVDIMM. Un incidente per controller; rientra quando torna integro |
| Controller Temperature Above 65 °C | Hardware | Avviso | `hpenimble_controller_temperature_celsius`, Max per `component`, ultimi 10 minuti | > 65 — un sensore di temperatura del controller resta sopra i 65 °C; rientra a ≤ 58.5 |
| Physical Drive Failed or Degraded | Hardware | Critico | `hpenimble_disk_unhealthy`, Max per `component`, ultimi 10 minuti | > 0 — un SSD o HDD fisico è guasto, difettoso o degradato. Un incidente per disco; rientra quando viene sostituito o torna integro |
| Drive Shelf Unhealthy | Hardware | Critico | `hpenimble_shelf_unhealthy`, Max per `component`, ultimi 10 minuti | > 0 — uno shelf di unità principale o di espansione segnala un guasto di PSU, ventola, temperatura o enclosure. Un incidente per shelf; rientra quando torna integro |
| Network or FC Port Down | Hardware | Avviso | `hpenimble_port_offline`, Max per `component`, ultimi 10 minuti | > 0 — un'interfaccia Ethernet o una porta Fibre Channel configurata ha perso il collegamento. Le porte non configurate sono ignorate. Un incidente per porta; rientra quando il collegamento torna attivo |
| Array Capacity Above 80% | Capacità | Avviso | `hpenimble_array_capacity_used_percent`, Max, ultimi 15 minuti | > 80 — la capacità di storage utilizzabile nel gruppo supera l'80%; rientra a ≤ 72 |
| Array Capacity Above 90% | Capacità | Critico | `hpenimble_array_capacity_used_percent`, Max, ultimi 15 minuti | > 90 — la capacità di storage utilizzabile nel gruppo supera il 90%; rientra a ≤ 81 |
| Pool Capacity Above 85% | Capacità | Avviso | `hpenimble_pool_capacity_used_percent`, Max per `pool`, ultimi 15 minuti | > 85 — un pool di storage supera l'85% della capacità utilizzabile. Un incidente per pool; rientra a ≤ 76.5 |
| Replication Partner Unhealthy | Replica | Critico | `hpenimble_partner_unhealthy`, Max per `partner`, ultimi 10 minuti | > 0 — un partner di replica è irraggiungibile, in pausa o segnala un errore di sincronizzazione. Un incidente per partner; rientra quando torna raggiungibile e in sincronizzazione |
| High Read Latency | Prestazioni | Avviso | `hpenimble_array_latency_usec` filtrata su `operation=read`, Avg, ultimi 15 minuti | > 10000 µs (10 ms) — la latenza di lettura dell'array supera in media 10 ms su 15 minuti; rientra a ≤ 9000 |
| High Write Latency | Prestazioni | Avviso | `hpenimble_array_latency_usec` filtrata su `operation=write`, Avg, ultimi 15 minuti | > 10000 µs (10 ms) — la latenza di scrittura dell'array supera in media 10 ms su 15 minuti; rientra a ≤ 9000 |

**Gravità** è l'etichetta che mostra il selettore. L'incidente e l'avviso creati da un modello partono dalla gravità di incidente e di avviso più alta del tuo progetto; cambiale nel criterio.

- **Array Stopped Reporting** conta la serie di identità della piattaforma (`purefa_info` o `purefb_info`, che ogni endpoint letto dall'agente esporta a ogni lettura, oppure `powermax_array_info`, che ogni raccolta PowerMax scrive); quella di un PowerScale è `powerscale_cluster_health`, che l'interrogazione del cluster da parte dell'agente invia ogni minuto. Quando i dati smettono di arrivare, gli altri modelli non hanno nulla da confrontare e mantengono il loro ultimo stato, quindi è questo il modello che te lo segnala.
- **Gli avvisi aperti e gli stati hardware usano Max** di una serie che esiste solo finché l'avviso è aperto o il componente è in quello stato, quindi lo stato supera la soglia quando si è visto per tutta la finestra di 5 minuti.
- **Ogni modello per oggetto raggruppa sull'etichetta propria dell'oggetto** (`summary`, `component_name`, `host`, `local_pod`, `name` e, su un PowerMax, `description`, `component`, `srp`, `srdf_group` e `storage_group`, e quelle di un PowerScale: `node`, `drive`, `quota` e `protocol`), quindi scatta un incidente per ogni oggetto interessato, e l'incidente lo nomina.
- **I modelli di latenza usano Avg** della media per operazione calcolata dall'array stesso, e i modelli di capacità **Max** della sua percentuale di utilizzo. Le latenze sono fissate in microsecondi e la capacità in percentuale.
- **Hardware Component Unhealthy usa Min** per componente: la sua salute vale 1 quando è in salute e scende a 0 quando non lo è.

Non c'è un modello FlashArray per la latenza di ogni volume, perché la soglia giusta dipende dal carico di lavoro: costruiscilo dal catalogo con un raggruppamento su `name`. La previsione della capacità richiede un andamento di crescita più che una soglia, e l'usura dei dischi non ha una serie su cui generare avvisi.

## Metriche raccolte

L'agente invia tutto ciò che l'array esporta, e una sonda tutto ciò che legge da un PowerMax, nelle stesse unità (i millisecondi di Unisphere come microsecondi, i suoi MB al secondo come byte al secondo); le serie qui sotto sono il catalogo che offre il modulo del monitor. Ogni valore è un gauge calcolato dall'array stesso - le latenze sono microsecondi per operazione e il throughput è al secondo -, quindi non serve calcolare tassi. **Filtro** è il filtro sull'etichetta che dà alla serie il significato indicato dalla sua riga; il modulo lo applica per te.

### Salute dell'array

| Metrica              | Filtro | Piattaforma | Unità   | Descrizione                                                                                                                                                       |
| -------------------- | ------ | ----------- | ------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `purefa_alerts_open` | —      | FlashArray  | `count` | Una serie per ogni avviso aperto sull'array (valore 1), con le etichette `severity` (`critical`, `warning`, `info`, `hidden`), `category`, `code`, `component_type` e `summary` |
| `purefb_alerts_open` | —      | FlashBlade  | `count` | Una serie per ogni avviso aperto sul FlashBlade (valore 1), con le etichette `severity` (`info`, `warning`, `critical`), `code`, `component_name`, `component_type`, `summary` e `kburl` (l'articolo della knowledge base di Pure) |
| `powerstore_cluster` | — | PowerStore | `count` | 1 finché il cluster PowerStore è Configured (formato e in servizio), 0 in qualsiasi altro stato: Configuring, Expanding, Removing, Clustering_Failed o Unconfigured. |
| `netapp_cluster_new_status` | — | ONTAP | — | 1 finché ONTAP segnala il cluster come integro; indica anche che l'agente lo legge ancora |
| `netapp_cluster_subsystem_outstanding_alerts` | — | ONTAP | `count` | Avvisi aperti in ciascuno dei sottosistemi di integrità di ONTAP, per `subsystem` |
| `netapp_health_support_alerts` | — | ONTAP | `count` | Una serie per ogni avviso aperto dal monitor di integrità del sistema di ONTAP, finché è aperto |
| `netapp_ems_events` | — | ONTAP | `count` | Una serie per ogni evento EMS, per l'interrogazione che lo ha raccolto; quando un evento accoppiato si risolve, viene esportato ancora una volta come 0 |
| `powermax_alert_open` | — | PowerMax | `count` | Una serie per ogni avviso che Unisphere ha aperto per l'array (valore 1): non riconosciuto, non cancellato e di gravità Minor o superiore. La sua etichetta severity è critical (Critical e Fatal) o warning (Warning e Minor); le sue etichette alert_type, object e description dicono di cosa si tratta. Riconosci l'avviso in Unisphere e la serie scompare |
| `powermax_array_health_score` | — | PowerMax | `score` | Il punteggio di integrità dell'array secondo Unisphere, da 0 a 100, per health_metric: complessivo e per ogni area che valuta (capacità, configurazione, prestazioni, conformità al livello di servizio) |
| `powermax_array_performance_collection` | — | PowerMax | `count` | 1 mentre Unisphere raccoglie i dati sulle prestazioni a 5 minuti dell'array, 0 mentre non lo fa. Se è disattivata, OneUptime elenca comunque l'inventario e gli avvisi dell'array, ma non mostra alcun grafico delle prestazioni. Attivala in Unisphere in Settings > Performance > System Registrations |
| `powerscale_cluster_health` | — | PowerScale | — | La salute che OneFS riporta per il cluster: 0 è OK, 1 richiede attenzione, 2 è fuori servizio e 3 non è valido. Prendi il massimo per vedere qualsiasi cambiamento |
| `powerscale_cluster_offline_nodes` | — | PowerScale | `count` | Quanti nodi del cluster sono offline; l'etichetta `offline_nodes` elenca i loro numeri logici di nodo |
| `hpewsapi_alert_open` | — | 3PAR / Primera / Alletra | `count` | Una serie per ogni avviso aperto non riconosciuto segnalato dall'array tramite WSAPI (valore 1), Minor o più grave, con le etichette `severity`, `component`, `message_code` e `description` |
| `hpewsapi_array_performance_collection` | — | 3PAR / Primera / Alletra | `count` | 1 quando i dati sulle prestazioni ad alta risoluzione di System Reporter sono stati letti dall'array, 0 quando non sono disponibili o non restituiscono campioni |
| `hpewsapi_cpg_not_normal` | — | 3PAR / Primera / Alletra | `count` | Una serie per ogni Common Provisioning Group il cui stato è degradato o guasto (valore 1), in base alla sua etichetta `cpg` |
| `hpenimble_alarm_open` | — | Alletra 6000 / Nimble | `count` | Una serie per ogni allarme aperto non riconosciuto segnalato tramite la REST API di Nimble OS (valore 1), warning o critical, con le etichette `severity`, `category`, `object_name` e `description` |

### Capacità

| Metrica                                   | Filtro                       | Piattaforma | Unità   | Descrizione                                                                                                                           |
| ----------------------------------------- | ---------------------------- | ----------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| `purefa_array_space_utilization`          | —                            | FlashArray  | `%`     | Quota della capacità utilizzabile dell'array in uso. Pure genera i propri avvisi di capacità all'80 %, al 90 % e al 100 %             |
| `purefa_array_space_bytes`                | `space=capacity`             | FlashArray  | `bytes` | Capacità utilizzabile dell'array                                                                                                      |
| `purefa_array_space_bytes`                | `space=empty`                | FlashArray  | `bytes` | Capacità inutilizzata — seguine l'andamento per prevedere quando l'array si riempirà                                                 |
| `purefa_array_space_bytes`                | `space=snapshots`            | FlashArray  | `bytes` | Spazio fisico occupato solo dagli snapshot; una crescita rapida di solito significa che un gruppo di protezione conserva più snapshot del previsto |
| `purefa_array_space_data_reduction_ratio` | —                            | FlashArray  | `ratio` | Deduplica e compressione sull'intero array, p. es. 4.2 per 4.2:1. Un calo prolungato significa che i nuovi dati si riducono male       |
| `purefb_array_space_utilization`          | `type=array`                 | FlashBlade  | `%`     | Quota della capacità utilizzabile del FlashBlade in uso                                                                               |
| `purefb_array_space_bytes`                | `type=array`, `space=empty`  | FlashBlade  | `bytes` | Capacità inutilizzata del FlashBlade                                                                                                  |
| `purefb_array_space_data_reduction_ratio` | `type=array`                 | FlashBlade  | `ratio` | Riduzione dei dati sull'intero FlashBlade                                                                                             |
| `powerstore_cap_physical_used_percent` | — | PowerStore | `%` | Quota della capacità fisica di ciascuna appliance in uso, in percentuale: il suo spazio fisico usato sul suo totale fisico, dal riepilogo giornaliero dello spazio di PowerStore. PowerStore genera i propri avvisi di capacità dal 70%. Raggruppa per appliance_id. |
| `powerstore_cap_last_physical_total` | — | PowerStore | `bytes` | Capacità fisica utilizzabile di ciascuna appliance in byte. |
| `powerstore_cap_last_physical_used` | — | PowerStore | `bytes` | Capacità fisica che ciascuna appliance usa in byte, dopo deduplica e compressione. Seguine l'andamento per prevedere quando un'appliance si riempirà. |
| `powerstore_cap_last_logical_provisioned` | — | PowerStore | `bytes` | Capacità logica assegnata su ciascuna appliance in byte: la dimensione di ogni volume, file system e vVol che contiene, che può superare di molto la sua capacità fisica. |
| `powerstore_cap_last_logical_used` | — | PowerStore | `bytes` | Dati che gli host hanno scritto su ciascuna appliance in byte, prima della deduplica e della compressione. |
| `powerstore_cap_last_data_reduction` | — | PowerStore | `ratio` | Deduplica e compressione su ciascuna appliance, per esempio 3.4 per 3.4:1. Un calo prolungato significa che i dati appena scritti si riducono male: dati cifrati o già compressi. |
| `powerstore_cap_last_efficiency_ratio` | — | PowerStore | `ratio` | Efficienza complessiva di ciascuna appliance: la riduzione dei dati insieme ai risparmi di snapshot e thin provisioning. |
| `netapp_aggr_space_used_percent` | — | ONTAP | `%` | Quota dello spazio utilizzabile di ogni aggregato in uso — raggruppa per `aggr` |
| `netapp_aggr_space_total` | — | ONTAP | `bytes` | Spazio utilizzabile di ogni aggregato; la capacità del cluster è la loro somma |
| `netapp_aggr_space_used` | — | ONTAP | `bytes` | Spazio che ogni aggregato ha in uso o riservato |
| `netapp_aggr_space_available` | — | ONTAP | `bytes` | Spazio rimasto su ogni aggregato — seguine l'andamento per prevedere quando si riempirà |
| `netapp_aggr_inode_used_percent` | — | ONTAP | `%` | Quota dei file (inode) di ogni aggregato in uso |
| `netapp_aggr_new_status` | — | ONTAP | — | 1 finché un aggregato è online |
| `netapp_aggr_logical_used_wo_snapshots_flexclones` | — | ONTAP | `bytes` | Ciò che i dati di ogni aggregato occuperebbero senza l'efficienza dello storage, esclusi snapshot e FlexClone |
| `netapp_aggr_physical_used_wo_snapshots_flexclones` | — | ONTAP | `bytes` | Ciò che i dati di ogni aggregato occupano su disco dopo l'efficienza dello storage |
| `powermax_array_capacity_used_percent` | — | PowerMax | `%` | Quota della capacità utilizzabile dell'array in uso, in percentuale, su tutti i suoi pool di risorse di storage |
| `powermax_array_capacity_usable_bytes` | — | PowerMax | `bytes` | La capacità utilizzabile dell'array, in byte, come la riporta Unisphere |
| `powermax_array_capacity_used_bytes` | — | PowerMax | `bytes` | La capacità utilizzabile in uso dell'array, in byte |
| `powermax_array_capacity_subscribed_bytes` | — | PowerMax | `bytes` | La capacità di tutti i volumi thin dell'array, in byte: ciò che è stato promesso agli host, che può superare la capacità utilizzabile |
| `powermax_array_data_reduction_ratio` | — | PowerMax | `ratio` | Quante volte i dati scritti dagli host sono più grandi dello spazio che occupano dopo compressione e deduplica, secondo quanto riporta Unisphere |
| `powermax_srp_capacity_used_percent` | — | PowerMax | `%` | Quota della capacità utilizzabile in uso di ogni pool di risorse di storage, in percentuale, in base alla sua etichetta srp. Un pool che si riempie smette di accettare nuove scritture per ogni gruppo di storage al suo interno |
| `powermax_srp_capacity_used_bytes` | — | PowerMax | `bytes` | Capacità utilizzabile in uso di ogni pool di risorse di storage, in byte, in base alla sua etichetta srp |
| `powerscale_ifs_used_percent` | — | PowerScale | `%` | Frazione della capacità del cluster non più disponibile per le scritture: ciò che è in uso, più lo spazio che OneFS riserva ai virtual hot spare |
| `powerscale_ifs_available_bytes` | — | PowerScale | `bytes` | Spazio ancora disponibile per le scritture su `/ifs` |
| `powerscale_ifs_used_bytes` | — | PowerScale | `bytes` | Spazio in uso su `/ifs`, come lo conta OneFS |
| `powerscale_ifs_total_bytes` | — | PowerScale | `bytes` | La dimensione di `/ifs` sull'intero cluster |
| `powerscale_quota_used_percent` | — | PowerScale | `%` | L'uso di ogni quota come frazione del suo limite rigido, o del suo limite flessibile quando non ne ha uno rigido (l'etichetta `limit` indica quale) — raggruppa per `quota` |
| `powerscale_quota_usage_bytes` | — | PowerScale | `bytes` | Ciò che contiene ogni quota, come OneFS lo conteggia sulla quota |
| `hpewsapi_array_capacity_used_percent` | — | 3PAR / Primera / Alletra | `%` | Quota della capacità utilizzabile totale dell'array attualmente allocata, in percentuale |
| `hpewsapi_array_capacity_total_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Capacità totale dell'array su tutti i livelli di dischi, in byte |
| `hpewsapi_array_capacity_used_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Capacità allocata tra volumi, CPG e metadati di sistema, in byte |
| `hpewsapi_array_capacity_free_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Capacità libera non allocata rimanente sull'array, in byte |
| `hpewsapi_array_capacity_failed_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Capacità fisica non disponibile a causa di dischi o chunklet guasti, in byte |
| `hpewsapi_array_data_reduction_ratio` | — | 3PAR / Primera / Alletra | `ratio` | Rapporto combinato di deduplicazione e compressione riportato dall'array |
| `hpewsapi_array_compaction_ratio` | — | 3PAR / Primera / Alletra | `ratio` | Rapporto di compattazione da thin provisioning e rilevamento degli zeri riportato dall'array |
| `hpewsapi_cpg_capacity_used_percent` | — | 3PAR / Primera / Alletra | `%` | Quota del limite di crescita (o della dimensione del pool allocato) di ogni Common Provisioning Group attualmente usata, in base alla sua etichetta `cpg` |
| `hpewsapi_cpg_capacity_used_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Spazio usato in ogni Common Provisioning Group tra allocazioni utente, snapshot e admin, in base alla sua etichetta `cpg` |
| `hpewsapi_cpg_capacity_total_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Spazio totale allocato a ogni Common Provisioning Group, in base alla sua etichetta `cpg` |
| `hpenimble_array_capacity_used_percent` | — | Alletra 6000 / Nimble | `%` | Quota della capacità utilizzabile attualmente consumata da volumi compressi e snapshot nel gruppo, in percentuale |
| `hpenimble_array_capacity_total_bytes` | — | Alletra 6000 / Nimble | `bytes` | Capacità di storage utilizzabile totale del gruppo di array, in byte |
| `hpenimble_array_capacity_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | Capacità fisica consumata da volumi compressi e snapshot nel gruppo, in byte |
| `hpenimble_array_capacity_free_bytes` | — | Alletra 6000 / Nimble | `bytes` | Capacità utilizzabile rimanente disponibile per nuove scritture nel gruppo, in byte |
| `hpenimble_array_snapshot_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | Capacità fisica compressa consumata dagli snapshot nel gruppo, in byte |
| `hpenimble_array_data_reduction_ratio` | — | Alletra 6000 / Nimble | `ratio` | Rapporto combinato di riduzione dei dati da deduplicazione e compressione nel gruppo |
| `hpenimble_array_compression_ratio` | — | Alletra 6000 / Nimble | `ratio` | Rapporto di compressione inline nel gruppo |
| `hpenimble_array_dedupe_ratio` | — | Alletra 6000 / Nimble | `ratio` | Rapporto di deduplicazione inline nel gruppo |
| `hpenimble_pool_capacity_used_percent` | — | Alletra 6000 / Nimble | `%` | Quota della capacità utilizzabile di ogni pool di storage attualmente consumata, in base alla sua etichetta `pool` |
| `hpenimble_pool_capacity_total_bytes` | — | Alletra 6000 / Nimble | `bytes` | Capacità utilizzabile totale di ogni pool di storage, in base alla sua etichetta `pool` |
| `hpenimble_pool_capacity_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | Capacità fisica consumata in ogni pool di storage, in base alla sua etichetta `pool` |

### Prestazioni

| Metrica                                    | Filtro                                         | Piattaforma | Unità     | Descrizione                                                                                                  |
| ------------------------------------------ | ---------------------------------------------- | ----------- | --------- | ------------------------------------------------------------------------------------------------------------ |
| `purefa_array_performance_latency_usec`    | `dimension=usec_per_read_op`                   | FlashArray  | `µs`      | Latenza media di una lettura vista dagli host; le letture di un FlashArray di solito si completano ben sotto 1 ms |
| `purefa_array_performance_latency_usec`    | `dimension=usec_per_write_op`                  | FlashArray  | `µs`      | Latenza media di una scrittura vista dagli host                                                              |
| `purefa_array_performance_latency_usec`    | `dimension=usec_per_mirrored_write_op`         | FlashArray  | `µs`      | Latenza media di una scrittura su un pod esteso ActiveCluster, incluso il viaggio di andata e ritorno verso l'array partner |
| `purefa_array_performance_latency_usec`    | `dimension=san_usec_per_read_op`               | FlashArray  | `µs`      | Tempo che una lettura trascorre nella SAN; una latenza SAN alta con una latenza di servizio bassa indica il fabric o l'host |
| `purefa_array_performance_throughput_iops` | `dimension=reads_per_sec`                      | FlashArray  | `ops/s`   | Operazioni di lettura al secondo                                                                             |
| `purefa_array_performance_throughput_iops` | `dimension=writes_per_sec`                     | FlashArray  | `ops/s`   | Operazioni di scrittura al secondo                                                                           |
| `purefa_array_performance_bandwidth_bytes` | `dimension=read_bytes_per_sec`                 | FlashArray  | `bytes/s` | Byte letti al secondo                                                                                        |
| `purefa_array_performance_bandwidth_bytes` | `dimension=write_bytes_per_sec`                | FlashArray  | `bytes/s` | Byte scritti al secondo                                                                                      |
| `purefa_array_performance_queue_depth_ops` | —                                              | FlashArray  | `ops`     | Operazioni in coda sull'array; una coda che cresce con una latenza in aumento significa che gli host inviano più di quanto possa servire |
| `purefa_array_performance_average_bytes`   | `dimension=bytes_per_op`                       | FlashArray  | `bytes`   | Dimensione media di un'operazione — un I/O grande aumenta la latenza senza che ci sia nulla di sbagliato     |
| `purefb_array_performance_latency_usec`    | `dimension=usec_per_read_op`, `protocol=all`   | FlashBlade  | `µs`      | Latenza media di lettura su tutti i protocolli                                                               |
| `purefb_array_performance_latency_usec`    | `dimension=usec_per_write_op`, `protocol=all`  | FlashBlade  | `µs`      | Latenza media di scrittura su tutti i protocolli                                                             |
| `purefb_array_performance_throughput_iops` | `dimension=reads_per_sec`, `protocol=all`      | FlashBlade  | `ops/s`   | Operazioni di lettura al secondo su tutti i protocolli                                                       |
| `purefb_array_performance_throughput_iops` | `dimension=writes_per_sec`, `protocol=all`     | FlashBlade  | `ops/s`   | Operazioni di scrittura al secondo su tutti i protocolli                                                     |
| `purefb_array_performance_bandwidth_bytes` | `dimension=read_bytes_per_sec`, `protocol=all` | FlashBlade  | `bytes/s` | Byte letti al secondo su tutti i protocolli                                                                  |
| `purefb_array_performance_bandwidth_bytes` | `dimension=write_bytes_per_sec`, `protocol=all` | FlashBlade | `bytes/s` | Byte scritti al secondo su tutti i protocolli                                                               |
| `powerstore_perf_avg_read_latency` | — | PowerStore | `µs` | Latenza media di una lettura su ciascuna appliance, in microsecondi, sull'ultimo campione di cinque minuti di PowerStore. Le letture di PowerStore di solito si completano ben sotto 1 ms. |
| `powerstore_perf_avg_write_latency` | — | PowerStore | `µs` | Latenza media di una scrittura su ciascuna appliance, in microsecondi. |
| `powerstore_perf_avg_read_iops` | — | PowerStore | `ops/s` | Operazioni di lettura al secondo su ciascuna appliance. |
| `powerstore_perf_avg_write_iops` | — | PowerStore | `ops/s` | Operazioni di scrittura al secondo su ciascuna appliance. |
| `powerstore_perf_avg_read_bandwidth` | — | PowerStore | `bytes/s` | Byte letti al secondo su ciascuna appliance. |
| `powerstore_perf_avg_write_bandwidth` | — | PowerStore | `bytes/s` | Byte scritti al secondo su ciascuna appliance. |
| `powerstore_perf_avg_io_workload_cpu_utilization` | — | PowerStore | `%` | Quota dei core CPU che ciascuna appliance dedica all'I/O di storage che sono occupati, in percentuale. Valori alti prolungati significano che l'appliance è vicina al carico che può servire. |
| `netapp_cluster_read_latency` | — | ONTAP | `µs` | Latenza media di una lettura sull'intero cluster |
| `netapp_cluster_write_latency` | — | ONTAP | `µs` | Latenza media di una scrittura sull'intero cluster |
| `netapp_cluster_read_ops` | — | ONTAP | `ops/s` | Operazioni di lettura al secondo sull'intero cluster |
| `netapp_cluster_write_ops` | — | ONTAP | `ops/s` | Operazioni di scrittura al secondo sull'intero cluster |
| `netapp_cluster_total_ops` | — | ONTAP | `ops/s` | Tutte le operazioni al secondo sull'intero cluster, metadati compresi |
| `netapp_cluster_read_data` | — | ONTAP | `bytes/s` | Byte letti al secondo sull'intero cluster |
| `netapp_cluster_write_data` | — | ONTAP | `bytes/s` | Byte scritti al secondo sull'intero cluster |
| `netapp_aggr_read_latency` | — | ONTAP | `µs` | Latenza media di una lettura su ogni aggregato |
| `netapp_aggr_write_latency` | — | ONTAP | `µs` | Latenza media di una scrittura su ogni aggregato |
| `netapp_aggr_read_ops` | — | ONTAP | `ops/s` | Operazioni di lettura al secondo su ogni aggregato |
| `netapp_aggr_write_ops` | — | ONTAP | `ops/s` | Operazioni di scrittura al secondo su ogni aggregato |
| `netapp_svm_vol_read_latency` | — | ONTAP | `µs` | Latenza media di una lettura sui volumi di ogni SVM |
| `netapp_svm_vol_write_latency` | — | ONTAP | `µs` | Latenza media di una scrittura sui volumi di ogni SVM |
| `netapp_svm_vol_read_ops` | — | ONTAP | `ops/s` | Operazioni di lettura al secondo sui volumi di ogni SVM |
| `netapp_svm_vol_write_ops` | — | ONTAP | `ops/s` | Operazioni di scrittura al secondo sui volumi di ogni SVM |
| `netapp_svm_vol_read_data` | — | ONTAP | `bytes/s` | Byte letti al secondo dai volumi di ogni SVM |
| `netapp_svm_vol_write_data` | — | ONTAP | `bytes/s` | Byte scritti al secondo sui volumi di ogni SVM |
| `powermax_array_response_time_usec` | `operation=read` | PowerMax | `µs` | Tempo medio di una lettura dell'host sull'array, in microsecondi, nell'ultimo intervallo di 5 minuti di Unisphere (operation read) |
| `powermax_array_response_time_usec` | `operation=write` | PowerMax | `µs` | Tempo medio di una scrittura dell'host sull'array, in microsecondi, nell'ultimo intervallo di 5 minuti di Unisphere (operation write) |
| `powermax_array_read_iops` | — | PowerMax | `ops/s` | Letture dell'host al secondo sull'array: gli IO dell'host di Unisphere moltiplicati per la quota di letture |
| `powermax_array_write_iops` | — | PowerMax | `ops/s` | Scritture dell'host al secondo sull'array: gli IO dell'host di Unisphere moltiplicati per la quota di scritture |
| `powermax_array_read_throughput_bytes` | — | PowerMax | `bytes/s` | Byte al secondo che gli host leggono dall'array |
| `powermax_array_write_throughput_bytes` | — | PowerMax | `bytes/s` | Byte al secondo che gli host scrivono sull'array |
| `powermax_array_cache_hit_percent` | — | PowerMax | `%` | Quota dell'I/O degli host a cui l'array ha risposto dalla cache, in percentuale |
| `powermax_array_write_pending_percent` | — | PowerMax | `%` | Quota della cache dell'array che contiene scritture non ancora trasferite sulle sue unità, in percentuale. Vicino al limite, l'array rallenta le scritture degli host |
| `powermax_array_frontend_busy_percent` | — | PowerMax | `%` | Quanto sono occupati i director che servono gli host, in percentuale |
| `powermax_array_backend_busy_percent` | — | PowerMax | `%` | Quanto sono occupati i director che servono le unità, in percentuale |
| `powermax_array_srdf_busy_percent` | — | PowerMax | `%` | Quanto sono occupati i director che replicano verso altri array, in percentuale |
| `powermax_srp_response_time_usec` | — | PowerMax | `µs` | Tempo medio di un I/O in ogni pool di risorse di storage, in microsecondi, in base alla sua etichetta srp |
| `powerscale_cluster_ifs_read_bytes_per_second` | — | PowerScale | `bytes/s` | Byte letti da `/ifs` al secondo, sull'intero cluster |
| `powerscale_cluster_ifs_write_bytes_per_second` | — | PowerScale | `bytes/s` | Byte scritti in `/ifs` al secondo, sull'intero cluster |
| `powerscale_cluster_network_in_bytes_per_second` | — | PowerScale | `bytes/s` | Byte al secondo ricevuti dalle porte front-end del cluster |
| `powerscale_cluster_network_out_bytes_per_second` | — | PowerScale | `bytes/s` | Byte al secondo inviati dalle porte front-end del cluster |
| `powerscale_cluster_cpu_busy_percent` | — | PowerScale | `%` | Frazione del tempo di CPU in uso, in media sui nodi del cluster |
| `powerscale_protocol_latency_microseconds` | — | PowerScale | `µs` | Tempo medio di un'operazione per protocollo (NFS, SMB, HDFS, ...) su ogni nodo; il massimo è il nodo più lento — raggruppa per `protocol` o `node` |
| `powerscale_protocol_latency_max_microseconds` | — | PowerScale | `µs` | La singola operazione più lenta per protocollo su ogni nodo |
| `powerscale_protocol_operations_per_second` | — | PowerScale | `ops/s` | Operazioni al secondo per protocollo su ogni nodo; il massimo è il nodo più carico |
| `powerscale_protocol_in_bytes_per_second` | — | PowerScale | `bytes/s` | Byte al secondo che i client inviano tramite ogni protocollo a ogni nodo: scritture e richieste |
| `powerscale_protocol_out_bytes_per_second` | — | PowerScale | `bytes/s` | Byte al secondo inviati ai client tramite ogni protocollo da ogni nodo: letture e risposte |
| `hpewsapi_array_latency_usec` | `operation=read` | 3PAR / Primera / Alletra | `µs` | Tempo medio di servizio di lettura host ponderato per IOPS sull'array, in microsecondi, da System Reporter |
| `hpewsapi_array_latency_usec` | `operation=write` | 3PAR / Primera / Alletra | `µs` | Tempo medio di servizio di scrittura host ponderato per IOPS sull'array, in microsecondi, da System Reporter |
| `hpewsapi_array_read_iops` | — | 3PAR / Primera / Alletra | `ops/s` | Totale delle operazioni di lettura host al secondo sull'array, da System Reporter |
| `hpewsapi_array_write_iops` | — | 3PAR / Primera / Alletra | `ops/s` | Totale delle operazioni di scrittura host al secondo sull'array, da System Reporter |
| `hpewsapi_array_read_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Byte al secondo letti dall'array dagli host, da System Reporter |
| `hpewsapi_array_write_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Byte al secondo scritti sull'array dagli host, da System Reporter |
| `hpewsapi_array_cpu_busy_percent` | — | 3PAR / Primera / Alletra | `%` | Picco di utilizzo CPU del nodo controller sull'array, in percentuale, da System Reporter |
| `hpenimble_array_latency_usec` | `operation=read` | Alletra 6000 / Nimble | `µs` | Latenza media di lettura ponderata per IOPS sull'array negli ultimi 5 minuti, in microsecondi |
| `hpenimble_array_latency_usec` | `operation=write` | Alletra 6000 / Nimble | `µs` | Latenza media di scrittura ponderata per IOPS sull'array negli ultimi 5 minuti, in microsecondi |
| `hpenimble_array_read_iops` | — | Alletra 6000 / Nimble | `ops/s` | Totale delle operazioni di I/O di lettura al secondo sull'array negli ultimi 5 minuti |
| `hpenimble_array_write_iops` | — | Alletra 6000 / Nimble | `ops/s` | Totale delle operazioni di I/O di scrittura al secondo sull'array negli ultimi 5 minuti |
| `hpenimble_array_read_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | Larghezza di banda totale in lettura sull'array negli ultimi 5 minuti, in byte al secondo |
| `hpenimble_array_write_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | Larghezza di banda totale in scrittura sull'array negli ultimi 5 minuti, in byte al secondo |

### Volumi

| Metrica                                     | Filtro                           | Piattaforma | Unità     | Descrizione                                                   |
| ------------------------------------------- | -------------------------------- | ----------- | --------- | ------------------------------------------------------------- |
| `purefa_volume_performance_latency_usec`    | `dimension=usec_per_read_op`     | FlashArray  | `µs`      | Latenza media di lettura di ogni volume — raggruppa per `name` |
| `purefa_volume_performance_latency_usec`    | `dimension=usec_per_write_op`    | FlashArray  | `µs`      | Latenza media di scrittura di ogni volume                     |
| `purefa_volume_performance_throughput_iops` | `dimension=reads_per_sec`        | FlashArray  | `ops/s`   | Operazioni di lettura al secondo di ogni volume               |
| `purefa_volume_performance_throughput_iops` | `dimension=writes_per_sec`       | FlashArray  | `ops/s`   | Operazioni di scrittura al secondo di ogni volume             |
| `purefa_volume_performance_bandwidth_bytes` | `dimension=read_bytes_per_sec`   | FlashArray  | `bytes/s` | Byte letti al secondo da ogni volume                          |
| `purefa_volume_performance_bandwidth_bytes` | `dimension=write_bytes_per_sec`  | FlashArray  | `bytes/s` | Byte scritti al secondo su ogni volume                        |
| `purefa_volume_space_bytes`                 | `space=total_provisioned`        | FlashArray  | `bytes`   | Dimensione di ogni volume vista dagli host                    |
| `purefa_volume_space_bytes`                 | `space=total_physical`           | FlashArray  | `bytes`   | Spazio fisico usato da ogni volume dopo la riduzione dei dati |
| `purefa_volume_space_data_reduction_ratio`  | —                                | FlashArray  | `ratio`   | Rapporto di riduzione dei dati di ogni volume                 |
| `powerstore_volume_state` | — | PowerStore | `count` | 1 finché un volume è Ready, 0 finché è Initializing, Offline o in fase di eliminazione. Raggruppa per name per trovare il volume che gli host non raggiungono. |
| `powerstore_volume_size` | — | PowerStore | `bytes` | Dimensione di ciascun volume come la vedono gli host, in byte. |
| `powerstore_volume_logical_used` | — | PowerStore | `bytes` | Dati che gli host hanno scritto su ciascun volume in byte, prima della deduplica e della compressione. |
| `powerstore_metricvolume_avg_read_latency` | — | PowerStore | `µs` | Latenza media in lettura di ciascun volume in microsecondi. Raggruppa per volume_id, che contiene il nome del volume, per trovare il volume lento. |
| `powerstore_metricvolume_avg_write_latency` | — | PowerStore | `µs` | Latenza media in scrittura di ciascun volume in microsecondi. |
| `powerstore_metricvolume_avg_read_iops` | — | PowerStore | `ops/s` | Operazioni di lettura al secondo di ciascun volume. |
| `powerstore_metricvolume_avg_write_iops` | — | PowerStore | `ops/s` | Operazioni di scrittura al secondo di ciascun volume. |
| `powerstore_metricvolume_avg_read_bandwidth` | — | PowerStore | `bytes/s` | Byte letti al secondo da ciascun volume. |
| `powerstore_metricvolume_avg_write_bandwidth` | — | PowerStore | `bytes/s` | Byte scritti al secondo su ciascun volume. |
| `powerstore_volumegroup_logical_provisioned` | — | PowerStore | `bytes` | Capacità assegnata ai volumi di ciascun gruppo di volumi, in byte. Raggruppa per name. |
| `powerstore_volumegroup_logical_used` | — | PowerStore | `bytes` | Dati che gli host hanno scritto sui volumi di ciascun gruppo di volumi in byte, prima della deduplica e della compressione. |
| `powerstore_metricvg_avg_read_latency` | — | PowerStore | `µs` | Latenza media in lettura sui volumi di ciascun gruppo di volumi, in microsecondi. Raggruppa per volume_group_id, che contiene il nome del gruppo. |
| `powerstore_metricvg_avg_write_latency` | — | PowerStore | `µs` | Latenza media in scrittura sui volumi di ciascun gruppo di volumi, in microsecondi. |
| `powerstore_metricvg_avg_total_iops` | — | PowerStore | `ops/s` | Operazioni di lettura e scrittura al secondo sui volumi di ciascun gruppo di volumi. |
| `netapp_svm_new_status` | — | ONTAP | — | 1 finché una SVM è in esecuzione — raggruppa per `svm` |
| `netapp_svm_labels` | `state=stopped`, `type=data` | ONTAP | — | Una serie per ogni SVM di dati arrestata |
| `netapp_volume_size_used_percent` | — | ONTAP | `%` | Quota dello spazio di ogni volume in uso, come lo riporta `volume show` — raggruppa per `volume` e `svm` |
| `netapp_volume_size_total` | — | ONTAP | `bytes` | Dimensione utilizzabile di ogni volume, esclusa la riserva snapshot |
| `netapp_volume_size_used` | — | ONTAP | `bytes` | Spazio che ogni volume ha in uso |
| `netapp_volume_size_available` | — | ONTAP | `bytes` | Spazio rimasto in ogni volume |
| `netapp_volume_snapshots_size_used` | — | ONTAP | `bytes` | Spazio occupato dagli snapshot di ogni volume |
| `netapp_volume_inode_used_percent` | — | ONTAP | `%` | Quota dei file (inode) di ogni volume in uso |
| `netapp_volume_sis_total_saved_percent` | — | ONTAP | `%` | Quota dei dati di ogni volume risparmiata da deduplica e compressione |
| `netapp_volume_new_status` | — | ONTAP | — | 1 finché un volume è online |
| `netapp_volume_read_latency` | — | ONTAP | `µs` | Latenza media di una lettura su ogni volume |
| `netapp_volume_write_latency` | — | ONTAP | `µs` | Latenza media di una scrittura su ogni volume |
| `netapp_volume_read_ops` | — | ONTAP | `ops/s` | Operazioni di lettura al secondo su ogni volume |
| `netapp_volume_write_ops` | — | ONTAP | `ops/s` | Operazioni di scrittura al secondo su ogni volume |
| `netapp_volume_read_data` | — | ONTAP | `bytes/s` | Byte letti al secondo da ogni volume |
| `netapp_volume_write_data` | — | ONTAP | `bytes/s` | Byte scritti al secondo su ogni volume |
| `netapp_lun_size_used_percent` | — | ONTAP | `%` | Quota della dimensione di ogni LUN scritta dal suo host |
| `netapp_lun_size` | — | ONTAP | `bytes` | La dimensione che ogni LUN presenta ai suoi host |
| `netapp_lun_size_used` | — | ONTAP | `bytes` | Spazio occupato da ogni LUN nel suo volume |
| `netapp_lun_new_status` | — | ONTAP | — | 1 finché una LUN è online |
| `netapp_lun_avg_read_latency` | — | ONTAP | `µs` | Latenza media di una lettura su ogni LUN |
| `netapp_lun_avg_write_latency` | — | ONTAP | `µs` | Latenza media di una scrittura su ogni LUN |
| `netapp_lun_read_ops` | — | ONTAP | `ops/s` | Operazioni di lettura al secondo su ogni LUN |
| `netapp_lun_write_ops` | — | ONTAP | `ops/s` | Operazioni di scrittura al secondo su ogni LUN |
| `netapp_lun_read_data` | — | ONTAP | `bytes/s` | Byte letti al secondo da ogni LUN |
| `netapp_lun_write_data` | — | ONTAP | `bytes/s` | Byte scritti al secondo su ogni LUN |
| `powermax_storage_group_response_time_usec` | — | PowerMax | `µs` | Tempo medio di un I/O per ogni gruppo di storage, in microsecondi, in base alla sua etichetta storage_group, nell'ultimo intervallo di 5 minuti di Unisphere |
| `powermax_storage_group_read_response_time_usec` | — | PowerMax | `µs` | Tempo medio di una lettura per ogni gruppo di storage, in microsecondi, in base alla sua etichetta storage_group |
| `powermax_storage_group_write_response_time_usec` | — | PowerMax | `µs` | Tempo medio di una scrittura per ogni gruppo di storage, in microsecondi, in base alla sua etichetta storage_group |
| `powermax_storage_group_iops` | — | PowerMax | `ops/s` | I/O dell'host al secondo per ogni gruppo di storage, in base alla sua etichetta storage_group |
| `powermax_storage_group_throughput_bytes` | — | PowerMax | `bytes/s` | Byte al secondo che gli host leggono e scrivono per ogni gruppo di storage, in base alla sua etichetta storage_group |
| `powermax_storage_group_used_bytes` | — | PowerMax | `bytes` | La capacità usata dai volumi di ogni gruppo di storage, in byte, in base alla sua etichetta storage_group |
| `powermax_storage_group_host_io_limit_exceeded_percent` | — | PowerMax | `%` | Quota dell'intervallo in cui ogni gruppo di storage è stato frenato dal suo limite di I/O dell'host, in percentuale. Solo i gruppi di storage con un limite impostato la riportano |
| `powermax_storage_group_realtime_read_response_time_usec` | — | PowerMax | `µs` | Tempo di risposta in lettura dei gruppi di storage registrati per la raccolta in tempo reale in Unisphere, in microsecondi, ogni 5 secondi. Si possono registrare fino a 100 gruppi di storage per array |
| `powermax_storage_group_realtime_write_response_time_usec` | — | PowerMax | `µs` | Tempo di risposta in scrittura dei gruppi di storage registrati per la raccolta in tempo reale in Unisphere, in microsecondi, ogni 5 secondi |
| `powermax_storage_group_realtime_iops` | — | PowerMax | `ops/s` | I/O dell'host al secondo dei gruppi di storage registrati per la raccolta in tempo reale, ogni 5 secondi |
| `powermax_storage_group_realtime_throughput_bytes` | — | PowerMax | `bytes/s` | Byte al secondo dei gruppi di storage registrati per la raccolta in tempo reale, ogni 5 secondi |
| `powermax_volume_response_time_usec` | — | PowerMax | `µs` | Tempo medio di un I/O per ogni volume, in microsecondi, in base alla sua etichetta volume. Unisphere lo riporta solo per i volumi dei gruppi di storage registrati per la raccolta in tempo reale |
| `powermax_volume_iops` | — | PowerMax | `ops/s` | I/O dell'host al secondo per ogni volume, in base alla sua etichetta volume, per i volumi dei gruppi di storage registrati per la raccolta in tempo reale |
| `powermax_volume_used_bytes` | — | PowerMax | `bytes` | La capacità usata da ogni volume, in byte, in base alla sua etichetta volume |
| `hpewsapi_volume_read_latency_usec` | — | 3PAR / Primera / Alletra | `µs` | Tempo medio di servizio di lettura per ogni volume virtuale, in microsecondi, in base alla sua etichetta `volume` |
| `hpewsapi_volume_write_latency_usec` | — | 3PAR / Primera / Alletra | `µs` | Tempo medio di servizio di scrittura per ogni volume virtuale, in microsecondi, in base alla sua etichetta `volume` |
| `hpewsapi_volume_read_iops` | — | 3PAR / Primera / Alletra | `ops/s` | I/O di lettura al secondo per ogni volume virtuale, in base alla sua etichetta `volume` |
| `hpewsapi_volume_write_iops` | — | 3PAR / Primera / Alletra | `ops/s` | I/O di scrittura al secondo per ogni volume virtuale, in base alla sua etichetta `volume` |
| `hpewsapi_volume_read_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Byte al secondo letti da ogni volume virtuale, in base alla sua etichetta `volume` |
| `hpewsapi_volume_write_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Byte al secondo scritti su ogni volume virtuale, in base alla sua etichetta `volume` |
| `hpewsapi_volume_used_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Spazio usato da ogni volume virtuale tra spazio utente, snapshot e admin, in base alla sua etichetta `volume` |
| `hpenimble_volume_capacity_bytes` | — | Alletra 6000 / Nimble | `bytes` | Dimensione allocata di ogni volume, in base alla sua etichetta `volume` |
| `hpenimble_volume_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | Spazio fisico compresso consumato da ogni volume e dai suoi snapshot, in base alla sua etichetta `volume` |
| `hpenimble_volume_snapshot_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | Spazio compresso consumato dagli snapshot di ogni volume, in base alla sua etichetta `volume` |
| `hpenimble_volume_data_reduction_ratio` | — | Alletra 6000 / Nimble | `ratio` | Rapporto effettivo di riduzione dei dati per ogni volume, in base alla sua etichetta `volume` |
| `hpenimble_volume_read_latency_usec` | — | Alletra 6000 / Nimble | `µs` | Latenza media di lettura su 5 minuti per ogni volume, in microsecondi, in base alla sua etichetta `volume` |
| `hpenimble_volume_write_latency_usec` | — | Alletra 6000 / Nimble | `µs` | Latenza media di scrittura su 5 minuti per ogni volume, in microsecondi, in base alla sua etichetta `volume` |
| `hpenimble_volume_read_iops` | — | Alletra 6000 / Nimble | `ops/s` | IOPS medi di lettura su 5 minuti per ogni volume, in base alla sua etichetta `volume` |
| `hpenimble_volume_write_iops` | — | Alletra 6000 / Nimble | `ops/s` | IOPS medi di scrittura su 5 minuti per ogni volume, in base alla sua etichetta `volume` |
| `hpenimble_volume_read_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | Larghezza di banda media in lettura su 5 minuti per ogni volume, in byte al secondo, in base alla sua etichetta `volume` |
| `hpenimble_volume_write_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | Larghezza di banda media in scrittura su 5 minuti per ogni volume, in byte al secondo, in base alla sua etichetta `volume` |

### Host

| Metrica                                   | Filtro                        | Piattaforma | Unità   | Descrizione                                                                                                                                    |
| ----------------------------------------- | ----------------------------- | ----------- | ------- | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| `purefa_host_connectivity_info`           | —                             | FlashArray  | `count` | Una serie per host (valore 1) con l'etichetta della sua connettività `status` (`healthy`, `critical`, `unused`) e `details` (`Redundant`, `Single Controller`, `None`, ...) |
| `purefa_host_performance_latency_usec`    | `dimension=usec_per_read_op`  | FlashArray  | `µs`    | Latenza media di lettura vista da ogni host — raggruppa per `host`                                                                             |
| `purefa_host_performance_latency_usec`    | `dimension=usec_per_write_op` | FlashArray  | `µs`    | Latenza media di scrittura vista da ogni host                                                                                                  |
| `purefa_host_performance_throughput_iops` | `dimension=reads_per_sec`     | FlashArray  | `ops/s` | Operazioni di lettura al secondo di ogni host                                                                                                  |
| `purefa_host_performance_throughput_iops` | `dimension=writes_per_sec`    | FlashArray  | `ops/s` | Operazioni di scrittura al secondo di ogni host                                                                                                |
| `hpewsapi_host_active_paths` | — | 3PAR / Primera / Alletra | `count` | Numero di percorsi initiator Fibre Channel e iSCSI attivi connessi per ogni host, in base alla sua etichetta `host` |
| `hpenimble_host_initiators` | — | Alletra 6000 / Nimble | `count` | Numero di initiator Fibre Channel o iSCSI registrati in ogni gruppo initiator, in base alla sua etichetta `host` |

### Replica

| Metrica                                              | Filtro                                 | Piattaforma | Unità     | Descrizione                                                                                                                                                  |
| ---------------------------------------------------- | -------------------------------------- | ----------- | --------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `purefa_pod_replica_links_lag_max_msec`              | —                                      | FlashArray  | `ms`      | Ritardo di replica massimo di ogni collegamento di replica dei pod (ActiveDR / asincrono), con le etichette `local_pod`, `remote_pod`, `remote`, `direction` e `status` — raggruppa per `local_pod` |
| `purefa_pod_replica_links_lag_average_msec`          | —                                      | FlashArray  | `ms`      | Ritardo di replica medio di ogni collegamento di replica dei pod                                                                                             |
| `purefa_pod_performance_replication_bandwidth_bytes` | `direction=total`                      | FlashArray  | `bytes/s` | Traffico di replica di ogni pod, con le etichette `direction` e `dimension`                                                                                  |
| `purefa_pod_performance_latency_usec`                | `dimension=usec_per_mirrored_write_op` | FlashArray  | `µs`      | Latenza media di scrittura in mirroring di ogni pod ActiveCluster                                                                                            |
| `powerstore_metro_witness_status` | — | PowerStore | `count` | Stato di ciascun witness Metro: 0 OK, 1 parzialmente connesso, 2 disconnesso, 3 in eliminazione, 4 in inizializzazione. Sopra 0, una sessione Metro potrebbe non eseguire il failover da sola. |
| `netapp_snapmirror_lag_time` | — | ONTAP | `s` | Quanto la destinazione di ogni relazione SnapMirror è indietro rispetto alla sua origine |
| `netapp_snapmirror_schedule_seconds` | — | ONTAP | `s` | Ogni quanto trasferisce la pianificazione di ogni relazione; l'agente la scrive a partire dal nome della pianificazione |
| `netapp_snapmirror_last_transfer_duration` | — | ONTAP | `s` | Quanto è durato l'ultimo trasferimento di ogni relazione |
| `netapp_snapmirror_last_transfer_size` | — | ONTAP | `bytes` | Quanto ha inviato l'ultimo trasferimento di ogni relazione |
| `netapp_snapmirror_update_failed_count` | — | ONTAP | `count` | Quanti aggiornamenti di ogni relazione non sono riusciti; cresce soltanto |
| `netapp_snapmirror_labels` | `healthy=false` | ONTAP | — | Una serie per ogni relazione che ONTAP segnala come non integra, con il motivo in `unhealthy_reason` |
| `powermax_srdf_group_not_healthy` | — | PowerMax | `count` | Una serie per ogni gruppo SRDF il cui collegamento è offline o le cui coppie sono sospese, partizionate, divise, in failover o non valide (valore 1), con le sue etichette srdf_group, state e remote_symmetrix_id. La serie è assente finché il gruppo replica |
| `powermax_srdf_group_lag_seconds` | — | PowerMax | `s` | Quanto è indietro la copia remota di ogni gruppo SRDF asincrono, in secondi, in base alla sua etichetta srdf_group. Un failover adesso perderebbe le scritture di quel periodo |
| `powermax_srdf_group_throughput_bytes` | — | PowerMax | `bytes/s` | Byte al secondo che ogni gruppo SRDF invia al suo array remoto, in base alla sua etichetta srdf_group |
| `powermax_srdf_group_response_time_usec` | — | PowerMax | `µs` | Tempo medio impiegato da una scrittura replicata per raggiungere l'array remoto per ogni gruppo SRDF, in microsecondi, in base alla sua etichetta srdf_group |
| `hpewsapi_rcg_not_healthy` | — | 3PAR / Primera / Alletra | `count` | Una serie per ogni gruppo Remote Copy il cui stato è fermo, in failsafe o in registrazione, o il cui stato di sincronizzazione non è sincronizzato o è obsoleto (valore 1), in base alla sua etichetta `rcg` |
| `hpenimble_partner_unhealthy` | — | Alletra 6000 / Nimble | `count` | Una serie per ogni partner di replica irraggiungibile, in pausa o che segnala un errore di sincronizzazione (valore 1), in base alla sua etichetta `partner` |

### Hardware

| Metrica                                       | Filtro                           | Piattaforma | Unità      | Descrizione                                                                                                                                                                                                  |
| --------------------------------------------- | -------------------------------- | ----------- | ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `purefa_hw_component_status`                  | —                                | FlashArray  | `count`    | Una serie per componente hardware (valore 1) — chassis, controller, alloggiamenti di dischi e NVRAM, alimentatori, ventole, sensori di temperatura, porte Ethernet e Fibre Channel — con l'etichetta `component_status` (`ok`, `critical`, `degraded`, `device_off`, `identifying`, `not_installed`, `unknown`) |
| `purefa_hw_component_temperature_celsius`     | —                                | FlashArray  | `°C`       | Temperatura di ogni sensore — raggruppa per `component_name`                                                                                                                                                 |
| `purefa_drive_capacity_bytes`                 | —                                | FlashArray  | `bytes`    | Capacità grezza di ogni disco, con l'etichetta del suo `component_status` (`healthy`, `failed`, `missing`, `recovering`, `unhealthy`, `empty`, ...) e del suo tipo                                           |
| `purefa_network_interface_performance_errors` | `dimension=total_errors_per_sec` | FlashArray  | `errors/s` | Errori al secondo su ogni interfaccia Ethernet e Fibre Channel — errori persistenti di solito indicano un cavo, un'ottica o una porta dello switch difettosi                                                 |
| `purefb_hardware_health`                      | —                                | FlashBlade  | —          | Salute di ogni componente hardware (blade, moduli fabric, alimentatori, ventole, ...): 1 = in salute, 2 = inutilizzato, 0 = non in salute. Prendi il minimo per `name`                                        |
| `powerstore_hardware_node_state` | — | PowerStore | `count` | 1 finché un nodo di un'appliance è Healthy, 0 in qualsiasi altro stato, che la sua etichetta state indica (Failed, Disconnected, Initializing...). Raggruppa per name e appliance_id. |
| `powerstore_hardware_drive_state` | — | PowerStore | `count` | 1 finché un'unità è Healthy, 0 quando si è guastata, è stata rimossa o non è pronta. Raggruppa per name per aprire un incidente per unità. |
| `powerstore_wear_metrics_by_drive` | — | PowerStore | `%` | Quota della durata in scrittura rimasta a ciascuna unità, in percentuale. Un'unità vicina a 0 è vicina alla fine della sua vita: pianificane la sostituzione. |
| `powerstore_hardware_fan_state` | — | PowerStore | `count` | 1 finché il modulo ventola di un nodo è Healthy, 0 quando si è guastato o è stato rimosso. |
| `powerstore_hardware_power_supply_state` | — | PowerStore | `count` | 1 finché l'alimentatore di un nodo è Healthy, 0 quando si è guastato, ha perso l'alimentazione in ingresso o è stato scollegato. |
| `powerstore_hardware_battery_state` | — | PowerStore | `count` | 1 finché il modulo batteria di backup di un nodo è Healthy, 0 quando è guasto o scollegato. |
| `powerstore_fc_port_is_link_up` | — | PowerStore | `count` | 1 finché il collegamento di una porta Fibre Channel è attivo, 0 finché è inattivo, come lo è sempre una porta senza cavo. Raggruppa per fc_port_id, che contiene il nome della porta. |
| `powerstore_eth_port_is_link_up` | — | PowerStore | `count` | 1 finché il collegamento di una porta Ethernet è attivo, 0 finché è inattivo. Raggruppa per eth_port_id, che contiene il nome della porta. |
| `powerstore_metricfcport_avg_read_latency` | — | PowerStore | `µs` | Latenza media di una lettura attraverso ciascuna porta Fibre Channel, in microsecondi. |
| `powerstore_metricfcport_avg_write_latency` | — | PowerStore | `µs` | Latenza media di una scrittura attraverso ciascuna porta Fibre Channel, in microsecondi. |
| `powerstore_metricfcport_avg_total_iops` | — | PowerStore | `ops/s` | Operazioni di lettura e scrittura al secondo attraverso ciascuna porta Fibre Channel. |
| `powerstore_metricfcport_avg_total_bandwidth` | — | PowerStore | `bytes/s` | Byte letti e scritti al secondo attraverso ciascuna porta Fibre Channel. |
| `powerstore_metricfcport_avg_invalid_crc_count_ps` | — | PowerStore | `errors/s` | Frame ricevuti con un CRC non valido al secondo su ciascuna porta Fibre Channel. Errori prolungati indicano di solito un cavo, un'ottica o una porta dello switch difettosi. |
| `powerstore_metricfcport_avg_link_failure_count_ps` | — | PowerStore | `errors/s` | Guasti di collegamento al secondo su ciascuna porta Fibre Channel. Ognuno merita un controllo del cavo, dell'ottica e dello switch della porta. |
| `powerstore_metricethport_avg_bytes_rx_ps` | — | PowerStore | `bytes/s` | Byte ricevuti al secondo su ciascuna porta Ethernet. |
| `powerstore_metricethport_avg_bytes_tx_ps` | — | PowerStore | `bytes/s` | Byte trasmessi al secondo su ciascuna porta Ethernet. |
| `powerstore_metricethport_avg_pkt_rx_crc_error_ps` | — | PowerStore | `errors/s` | Pacchetti ricevuti con un errore CRC al secondo su ciascuna porta Ethernet. Errori prolungati indicano di solito un cavo, un'ottica o una porta dello switch difettosi. |
| `netapp_node_new_status` | — | ONTAP | — | 1 finché ONTAP segnala un nodo come integro — raggruppa per `node` |
| `netapp_node_avg_processor_busy` | — | ONTAP | `%` | Quanto sono occupati i processori di ogni nodo |
| `netapp_node_failed_fan` | — | ONTAP | `count` | Ventole guaste di ogni nodo |
| `netapp_node_failed_power` | — | ONTAP | `count` | Alimentatori guasti di ogni nodo |
| `netapp_node_uptime` | — | ONTAP | `s` | Da quanto tempo è attivo ogni nodo; un calo è un riavvio o un giveback |
| `netapp_disk_new_status` | — | ONTAP | — | 1 finché un disco non segnala alcuna interruzione — raggruppa per `disk` |
| `netapp_health_disk_alerts` | — | ONTAP | `count` | Una serie per ogni disco che ONTAP segnala come rotto o non assegnato, finché lo è |
| `netapp_shelf_new_status` | — | ONTAP | — | 1 finché uno shelf di dischi è online |
| `netapp_health_shelf_alerts` | — | ONTAP | `count` | Una serie per ogni guasto che ONTAP segnala su uno shelf di dischi, finché dura |
| `netapp_shelf_psu_status` | — | ONTAP | — | 1 finché l'alimentatore di uno shelf è in stato normale |
| `netapp_shelf_fan_status` | — | ONTAP | — | 1 finché la ventola di uno shelf è in stato normale |
| `netapp_shelf_temperature_status` | — | ONTAP | — | 1 finché il sensore di temperatura di uno shelf è entro le sue soglie |
| `netapp_shelf_temperature_reading` | — | ONTAP | `°C` | Ciò che legge ogni sensore di temperatura degli shelf |
| `netapp_environment_sensor_status` | — | ONTAP | — | 1 finché un sensore ambientale di un nodo è entro le sue soglie |
| `netapp_health_node_alerts` | — | ONTAP | `count` | Una serie per ogni nodo che ONTAP segnala come non integro, finché lo è |
| `netapp_health_ha_alerts` | — | ONTAP | `count` | Una serie per ogni nodo che non può eseguire il takeover del suo partner HA, finché non può |
| `netapp_net_port_status` | — | ONTAP | — | 1 finché il collegamento di una porta Ethernet è attivo |
| `netapp_health_network_ethernet_port_alerts` | — | ONTAP | `count` | Una serie per ogni porta Ethernet abilitata inattiva, finché lo è |
| `netapp_nic_rx_bytes` | — | ONTAP | `bytes/s` | Byte ricevuti al secondo da ogni porta Ethernet |
| `netapp_nic_tx_bytes` | — | ONTAP | `bytes/s` | Byte inviati al secondo da ogni porta Ethernet |
| `netapp_nic_util_percent` | — | ONTAP | `%` | Quanta parte della velocità di ogni porta Ethernet è in uso |
| `netapp_nic_rx_total_errors` | — | ONTAP | `count` | Errori di ricezione contati da ogni porta Ethernet nell'ultimo minuto |
| `netapp_fcp_read_data` | — | ONTAP | `bytes/s` | Byte letti al secondo attraverso ogni porta Fibre Channel |
| `netapp_fcp_write_data` | — | ONTAP | `bytes/s` | Byte scritti al secondo attraverso ogni porta Fibre Channel |
| `netapp_fcp_util_percent` | — | ONTAP | `%` | Quanta parte della velocità di ogni porta Fibre Channel è in uso |
| `netapp_fcp_link_failure` | — | ONTAP | `count` | Interruzioni del collegamento contate da ogni porta Fibre Channel nell'ultimo minuto |
| `powermax_director_offline` | — | PowerMax | `count` | Una serie per ogni director che non è online (valore 1), con le sue etichette director, role e status. La serie è assente finché ogni director è online |
| `powermax_director_busy_percent` | — | PowerMax | `%` | Quanto è occupato ogni director, in percentuale, in base alla sua etichetta component (come FA-1D) |
| `powermax_port_offline` | — | PowerMax | `count` | Una serie per ogni porta che serve host o SRDF (in un port group, una masking view o un gruppo SRDF) ma non è attiva (valore 1), con le sue etichette component, protocol e status. Le porte che nessuno usa sono escluse: potrebbero essere spente di proposito |
| `powermax_port_busy_percent` | — | PowerMax | `%` | Quanto è occupata ogni porta, in percentuale, in base alla sua etichetta component (come FA-1D:4) |
| `powermax_port_read_throughput_bytes` | — | PowerMax | `bytes/s` | Byte al secondo letti attraverso ogni porta, in base alla sua etichetta component |
| `powermax_port_rx_power_milliwatts` | — | PowerMax | `mW` | La potenza luminosa che riceve ogni porta ottica, in milliwatt, in base alla sua etichetta component. Un valore in calo indica un'ottica o un cavo che si sta guastando. Richiede Unisphere 10.3 o successivo |
| `powerscale_node_health` | — | PowerScale | — | La salute che riporta ogni nodo: 0 è OK, 1 richiede attenzione, 2 è fuori servizio e 3 non è valido — raggruppa per `node` |
| `powerscale_node_read_only` | — | PowerScale | — | 1 finché un nodo è in modalità di sola lettura, 0 altrimenti — raggruppa per `node` |
| `powerscale_node_cpu_busy_percent` | — | PowerScale | `%` | Frazione del tempo di CPU in uso di ogni nodo — raggruppa per `node` |
| `powerscale_node_ifs_read_bytes_per_second` | — | PowerScale | `bytes/s` | Byte letti da `/ifs` al secondo tramite ogni nodo |
| `powerscale_node_ifs_write_bytes_per_second` | — | PowerScale | `bytes/s` | Byte scritti in `/ifs` al secondo tramite ogni nodo |
| `powerscale_drive_size_bytes` | — | PowerScale | `bytes` | Una serie per alloggiamento di disco, con la dimensione del disco come valore e le etichette `status` (`HEALTHY`, `SMARTFAIL`, `DEAD`, ...), `model` e `serial` |
| `powerscale_drive_operations_per_second` | — | PowerScale | `ops/s` | Operazioni al secondo servite da ogni disco — raggruppa per `drive` |
| `powerscale_temperature_celsius` | — | PowerScale | `°C` | La lettura di ogni sensore di temperatura su ogni nodo; il massimo per nodo è il suo sensore più caldo |
| `powerscale_fan_speed_rpm` | — | PowerScale | `rpm` | La velocità di ogni ventola su ogni nodo; il minimo individua una ventola che rallenta |
| `powerscale_interface_status` | — | PowerScale | — | Lo stato di ogni porta di nodo: 1 è attiva, 2 è inattiva, 7 è inattiva sotto la porta (nessun collegamento); `admin_status` vale 1 per una porta che dovrebbe essere attiva |
| `hpewsapi_node_offline` | — | 3PAR / Primera / Alletra | `count` | Una serie per ogni nodo controller offline, degradato o guasto (valore 1), in base alla sua etichetta `component` |
| `hpewsapi_node_cpu_busy_percent` | — | 3PAR / Primera / Alletra | `%` | Percentuale di utilizzo CPU per ogni nodo controller, in base alla sua etichetta `component` |
| `hpewsapi_disk_unhealthy` | — | 3PAR / Primera / Alletra | `count` | Una serie per ogni disco fisico il cui stato è degradato o guasto (valore 1), in base alla sua etichetta `component` |
| `hpewsapi_disk_temperature_celsius` | — | 3PAR / Primera / Alletra | `°C` | Temperatura rilevata per ogni disco fisico, in gradi Celsius, in base alla sua etichetta `component` |
| `hpewsapi_port_offline` | — | 3PAR / Primera / Alletra | `count` | Una serie per ogni porta host, disco o Remote Copy configurata il cui stato del collegamento non è pronto (valore 1), in base alla sua etichetta `component` (le porte libere sono ignorate) |
| `hpewsapi_port_busy_percent` | — | 3PAR / Primera / Alletra | `%` | Percentuale di occupazione per ogni porta del controller, in base alla sua etichetta `component` |
| `hpewsapi_port_iops` | — | 3PAR / Primera / Alletra | `ops/s` | Totale delle operazioni di I/O al secondo attraverso ogni porta del controller, in base alla sua etichetta `component` |
| `hpewsapi_port_read_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Byte al secondo letti attraverso ogni porta del controller, in base alla sua etichetta `component` |
| `hpewsapi_port_write_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Byte al secondo scritti attraverso ogni porta del controller, in base alla sua etichetta `component` |
| `hpenimble_controller_unhealthy` | — | Alletra 6000 / Nimble | `count` | Una serie per ogni controller il cui stato, alimentazione, ventola, temperatura o stato della batteria NVDIMM è degradato o guasto (valore 1), in base alla sua etichetta `component` |
| `hpenimble_controller_temperature_celsius` | — | Alletra 6000 / Nimble | `°C` | Lettura più alta del sensore di temperatura su ogni controller, in gradi Celsius, in base alla sua etichetta `component` |
| `hpenimble_disk_unhealthy` | — | Alletra 6000 / Nimble | `count` | Una serie per ogni SSD o HDD fisico il cui stato o stato RAID è guasto, difettoso o degradato (valore 1), in base alla sua etichetta `component` |
| `hpenimble_disk_temperature_celsius` | — | Alletra 6000 / Nimble | `°C` | Temperatura rilevata per ogni disco fisico, in gradi Celsius, in base alla sua etichetta `component` |
| `hpenimble_shelf_unhealthy` | — | Alletra 6000 / Nimble | `count` | Una serie per ogni shelf di unità il cui stato di enclosure, alimentazione, ventola o temperatura è degradato o guasto (valore 1), in base alla sua etichetta `component` |
| `hpenimble_port_offline` | — | Alletra 6000 / Nimble | `count` | Una serie per ogni interfaccia Ethernet o porta Fibre Channel configurata il cui collegamento è inattivo (valore 1), in base alla sua etichetta `component` (le porte non configurate sono ignorate) |

### File system

| Metrica                                        | Filtro                        | Piattaforma | Unità   | Descrizione                                                                                  |
| ---------------------------------------------- | ----------------------------- | ----------- | ------- | -------------------------------------------------------------------------------------------- |
| `purefb_file_systems_performance_latency_usec` | `dimension=usec_per_read_op`  | FlashBlade  | `µs`    | Latenza media di lettura di ogni file system — raggruppa per `name`                          |
| `purefb_file_systems_performance_latency_usec` | `dimension=usec_per_write_op` | FlashBlade  | `µs`    | Latenza media di scrittura di ogni file system                                               |
| `purefb_file_systems_space_bytes`              | `space=total_physical`        | FlashBlade  | `bytes` | Spazio fisico usato da ogni file system                                                      |
| `purefb_file_systems_space_bytes`              | `space=available_ratio`       | FlashBlade  | `ratio` | Quota della dimensione assegnata di ogni file system ancora disponibile, da 0 a 1 — vicino a 0 sta per riempire la sua quota |
| `powerstore_nas_server_operational_status` | — | PowerStore | `count` | 1 finché un server NAS è Started, 0 finché è Stopped, Starting, Stopping, in failover o Degraded (in funzione senza il suo nodo di riserva). Raggruppa per name. |
| `powerstore_metricnas_avg_read_latency` | — | PowerStore | `µs` | Latenza media di una lettura servita da ciascun server NAS, in microsecondi. Raggruppa per nas_id, che contiene il nome del server. |
| `powerstore_metricnas_avg_write_latency` | — | PowerStore | `µs` | Latenza media di una scrittura servita da ciascun server NAS, in microsecondi. |
| `powerstore_metricnas_avg_total_iops` | — | PowerStore | `ops/s` | Operazioni di lettura e scrittura al secondo servite da ciascun server NAS. |
| `powerstore_filesystem_logical_used_percent` | — | PowerStore | `%` | Quota della dimensione di ciascun file system in uso, in percentuale: il suo spazio logico usato sulla sua dimensione assegnata. Raggruppa per name. |
| `powerstore_filesystem_logical_provisioned` | — | PowerStore | `bytes` | Dimensione di ciascun file system come la vedono i client, in byte. |
| `powerstore_filesystem_logical_used` | — | PowerStore | `bytes` | Dati che i client hanno scritto su ciascun file system, in byte. |
| `powerstore_metricfilesystem_avg_read_latency` | — | PowerStore | `µs` | Latenza media di una lettura da ciascun file system, in microsecondi. Raggruppa per name. |
| `powerstore_metricfilesystem_avg_write_latency` | — | PowerStore | `µs` | Latenza media di una scrittura su ciascun file system, in microsecondi. |
| `powerstore_metricfilesystem_avg_read_iops` | — | PowerStore | `ops/s` | Operazioni di lettura al secondo di ciascun file system. |
| `powerstore_metricfilesystem_avg_write_iops` | — | PowerStore | `ops/s` | Operazioni di scrittura al secondo di ciascun file system. |

### Buckets

| Metrica                                   | Filtro                       | Piattaforma | Unità   | Descrizione                                           |
| ----------------------------------------- | ---------------------------- | ----------- | ------- | ----------------------------------------------------- |
| `purefb_buckets_performance_latency_usec` | `dimension=usec_per_read_op` | FlashBlade  | `µs`    | Latenza media di lettura di ogni bucket — raggruppa per `name` |
| `purefb_buckets_space_bytes`              | `space=total_physical`       | FlashBlade  | `bytes` | Spazio fisico usato da ogni bucket                    |
| `purefb_buckets_object_count`             | —                            | FlashBlade  | `count` | Numero di oggetti in ogni bucket                      |

## Criteri di monitoraggio

Un criterio confronta una delle query o formule del monitor con una soglia. I criteri di un monitor di array di storage non hanno un **Tipo di filtro**: ogni regola controlla il valore della metrica, con questi campi.

| Campo | Cosa fa |
| --- | --- |
| **Metrica** | La query o la formula da controllare, tramite il nome della sua variabile. |
| **Aggregazione** | Come i valori della finestra diventano un'unica risposta: **Media**, **Somma**, **Valore massimo**, **Valore minimo**, **Tutti i valori** (ogni valore deve corrispondere, su tutta la finestra) o **Qualsiasi valore** (ne basta uno). |
| **Condizione** | **Maggiore di**, **Minore di**, **Maggiore o uguale a**, **Minore o uguale a**, **Uguale a** o **Diverso da** — oppure una condizione di anomalia: **Anomalmente alto**, **Anomalmente basso** o **Anomalo**. **Nessun dato** è vera quando la query non ha restituito nulla nella finestra, **Dati presenti** quando ha restituito qualcosa. **Previsto sopra** e **Previsto sotto** corrispondono quando la tendenza della metrica nella finestra avrà superato la soglia alla fine di **Orizzonte**. |
| **Soglia** | Il valore con cui confrontare. Accanto c'è un elenco di unità quando la metrica ha un'unità. Non mostrato per le condizioni di anomalia. |
| **Sensibilità** | Solo condizioni di anomalia. **Bassa** (4σ), **Media** (3σ, il predefinito) o **Alta** (2σ). |
| **Finestra di riferimento** | Solo condizioni di anomalia. 14 giorni (il predefinito), 28, 60 o 90 giorni di storico. |
| **Se nessun dato** | In **Altri campi**. Cosa succede quando la finestra non ha campioni: **Ignore** (il predefinito), **Treat As Zero** o **Trigger**. |

Le condizioni di anomalia confrontano ogni valore con la stessa ora della settimana nel riferimento. Restano in uno stato «Learning», e non generano nulla, finché la finestra di riferimento non contiene abbastanza storico. Questo monitor filtra le sue query per attributi, quindi ogni query, e ogni serie di una query raggruppata, viene confrontata con il proprio storico, fin dove vengono conservate le vostre metriche. Se sono meno di due settimane, una somma, un conteggio o una query su un istogramma resta per sempre in quello stato, e tutto il resto viene confrontato con tutte le serie della metrica. Un percentile di un istogramma resta sempre in quello stato.

Alcuni criteri da cui partire:

- **Un volume è lento:** `purefa_volume_performance_latency_usec` filtrata su `dimension=usec_per_read_op`, Media, raggruppata per `name`, **Maggiore di** `2000`, negli ultimi 10 minuti.
- **L'array si sta riempiendo:** `purefa_array_space_utilization`, Massimo, **Maggiore di** `85`, negli ultimi 15 minuti.
- **Un host funziona su un solo controller:** `purefa_host_connectivity_info` filtrata su `status=critical`, Massimo, raggruppata per `host`, **Maggiore di** `0`.
- **Un file system FlashBlade è quasi pieno:** `purefb_file_systems_space_bytes` filtrata su `space=available_ratio`, Minimo, raggruppata per `name`, **Minore di** `0.05`.

### Criteri predefiniti

Un monitor che non costruisci da un modello parte con due criteri:

| Ordine | Criterio | Corrisponde quando | Poi |
| --- | --- | --- | --- |
| 1 | Verifica se _nome del monitor_ è offline | La prima query non ha dati per l'intera finestra | Segna il monitor come **Offline** e dichiara l'incidente «_nome del monitor_ è offline», che si risolve da solo quando il monitor rientra. |
| 2 | Verifica se _nome del monitor_ è online | La prima query ha dati | Segna il monitor come **Operativo**. |

> [!IMPORTANT]
> Un valore di `0` è un dato: una metrica che spesso vale zero, come i riavvii o gli errori, non porta il monitor offline. Per ricevere un avviso su un valore, parti da un modello o aggiungi un criterio con una soglia. Quando non arriva alcun dato e nessun criterio corrisponde, il monitor mantiene il suo stato e gli incidenti aperti restano aperti: il silenzio non è un ripristino. Lo stesso vale per una risorsa che diventa silenziosa mentre altre inviano dati, finché non ne invia di nuovo, viene archiviata o è rimasta silenziosa per 24 ore. Il tempo in cui OneUptime stesso non riceveva dati non conta mai come assenza di dati: un controllo la cui finestra lo contiene attende, come spiega [Quando OneUptime non riceve dati](/docs/monitor/when-oneuptime-is-not-receiving).

## Terraform

Il [provider Terraform di OneUptime](/docs/terraform/monitor-steps) porta la configurazione di un passaggio di monitor di array di storage nell'attributo `storage_array_monitor`: il JSON grezzo della configurazione `storageArrayMonitor` (`arrayIdentifier`, `storageSystem`, `resourceFilters`, `metricViewConfig`, `rollingTime`), scritto con `jsonencode()`:

```hcl title="main.tf"
monitor_steps = [{
  storage_array_monitor = jsonencode({
    arrayIdentifier = "my-storage-array"
    storageSystem   = "purestorage.flasharray"
    resourceFilters = {}
    rollingTime     = "Past 15 Minutes"
    metricViewConfig = {
      queryConfigs = [{
        metricAliasData = { metricVariable = "capacity_used_percent", title = "Capacity Used", description = "", legend = "" }
        metricQueryData = {
          filterData = {
            metricName     = "purefa_array_space_utilization"
            attributes     = {}
            aggegationType = "Max"
            aggregateBy    = {}
          }
        }
      }]
      formulaConfigs = []
    }
  })
  criteria = [ /* ... */ ]
}]
```

`arrayIdentifier` è lo `storage.array.name` dell'array - lo `STORAGE_ARRAY_NAME` con cui è stato avviato l'agente -, non il suo ID in OneUptime. `storageSystem` è `purestorage.flasharray`, `purestorage.flashblade`, `dell.powerstore`, `dell.powermax`, `dell.powerscale`, `netapp.ontap`, `hpe.3par` o `hpe.nimble`. Decide quale catalogo e quali modelli mostra il modulo, e quale etichetta legge un filtro di volume o hardware.

## Risoluzione dei problemi

:::details L'array non è nell'elenco Array di storage
Gli array si registrano da soli a partire dai dati dell'agente. Verifica che l'agente sia in esecuzione e invii dati (vedi la [guida dello Storage Array Agent](/docs/telemetry/storage-arrays)), e che `STORAGE_ARRAY_NAME` sia impostato.
:::

:::details Un modello di avvisi o di hardware non scatta mai
È il caso in cui tutto è in ordine. `purefa_alerts_open`, `purefa_hw_component_status`, `purefa_drive_capacity_bytes` e `purefa_host_connectivity_info` portano il loro stato in un'etichetta, e una serie filtrata su uno stato negativo (`severity=critical`, `component_status=failed`) esiste solo finché qualcosa è in quello stato. Per vedere la serie dietro un modello, esegui la sua query senza il filtro nella pagina **Metriche**.
:::

:::details Un monitor di latenza mostra valori sbagliati
Pure mette i valori di lettura, scrittura, scrittura in mirroring, SAN, coda e QoS su un solo nome di metrica, distinti solo dall'etichetta `dimension`, e una query senza filtro su `dimension` ne fa la media tutti insieme. Filtra su una sola dimensione, come fanno i modelli e il catalogo del modulo. Le serie per volume e per host mantengono solo `usec_per_read_op`, `usec_per_write_op` e `usec_per_mirrored_write_op`: l'agente scarta il resto per risparmiare serie, e solo `purefa_array_performance_latency_usec`, a livello di intero array, le mantiene tutte.
:::

:::details Un modello ONTAP su un evento EMS non scatta mai
Un modello EMS scatta solo finché un evento del suo tipo è nella sua finestra: Harvest esporta un evento una sola volta, per l'interrogazione che lo ha raccolto. Verifica che lo Harvest dell'agente esegua il collector `Ems` (lo fa così come viene fornito) e che l'evento sia nell'elenco predefinito di Harvest: `sk.panic`, `disk.outOfService` e gli eventi di allerta e di emergenza lo sono. Un guasto di ONTAP che dura (un disco rotto, un errore di uno shelf, un nodo che non può eseguire il takeover del suo partner) è sorvegliato anche dal suo modello di problema aperto, che resta aperto finché ONTAP non lo risolve.
:::

:::details Una finestra di 1 minuto non mostra dati
L'agente legge volumi, host e pod ogni 2 minuti, i file system e i bucket di un FlashBlade ogni 5, e le directory di FlashArray ogni 30, quindi una finestra di 1 minuto può non contenere alcun campione. Usa 5 minuti o più: 15 per file system e bucket, 60 per le directory.
:::

:::details Un monitor PowerMax non mostra dati
Una sonda legge un PowerMax ogni 5 minuti, quindi usa una finestra di 10 minuti o più. Tempi di risposta, IOPS e throughput richiedono la raccolta delle prestazioni di Unisphere, che il modello **Performance Collection Off** tiene d'occhio, e i valori di un volume richiedono che il suo gruppo di storage sia registrato per il tempo reale in Unisphere. La pagina della connessione in **Prodotti → Infrastruttura → Array di storage → Connessioni** dice cosa la sua ultima raccolta non è riuscita a leggere.
:::

:::details Gli incidenti scattano una volta per l'intero array invece che una volta per volume
Raggruppa la query per l'etichetta dell'oggetto: `name` per volumi, pod, directory, file system e bucket, `host` per gli host, e `component_name` per l'hardware FlashArray; su un PowerMax, `storage_group`, `volume`, `component` o `srdf_group`. Le etichette di Pure e di PowerMax non hanno prefisso, quindi `resource.name` non corrisponde a nulla.
:::

## Passaggi successivi

:::cards
- [Agent per array di storage](/docs/telemetry/storage-arrays): Installare l'agente che invia le metriche.
- [Monitor Ceph](/docs/monitor/ceph-monitor): Lo stesso tipo di monitor per i cluster di storage Ceph.
- [Monitor metriche](/docs/monitor/metrics-monitor): Generare avvisi su qualsiasi metrica, da qualsiasi fonte.
- [Panoramica degli incidenti](/docs/incidents/index): Cosa succede dopo che un criterio dichiara un incidente.
:::
