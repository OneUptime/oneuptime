# Dimensionamento e pianificazione della capacità

Pianifica CPU, memoria e disco per un OneUptime self-hosted su Kubernetes con il [chart Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime). Dimensiona separatamente i tre archivi di dati – **ClickHouse**, **PostgreSQL** e **Valkey** – e l'applicazione, parti da uno dei livelli qui sotto e correggi quando avrai numeri reali.

> [!IMPORTANT]
> I valori predefiniti del chart non sono un dimensionamento di produzione. Senza un profilo `scale`, i servizi che esegue richiedono **poca CPU e memoria**, circa 2 CPU e 4 GiB in tutto, e PostgreSQL e ClickHouse non ricevono alcun limite di memoria e piccoli volumi da **25 Gi**, perché il chart si installi su qualsiasi cluster. Per qualsiasi uso oltre una prova, imposta il profilo `scale` e i volumi che i [livelli di partenza](#livelli-di-partenza) indicano per la tua telemetria.

Usi invece l'installazione Docker Compose su un singolo server? Il suo dimensionamento è più semplice: consulta i [requisiti](/docs/installation/docker-compose#requisiti) (consigliati 16 GB di memoria, 8 core e 400 GB di disco).

:::cards
- [Cosa fa crescere ogni archivio](#cosa-fa-crescere-ogni-archivio): Tre archivi che crescono con tre cose diverse.
- [Livelli di partenza](#livelli-di-partenza): Il profilo `scale` e i volumi per la tua telemetria.
- [Alta disponibilità](#alta-disponibilità): Repliche e failover per ogni archivio.
- [Conservazione](#la-conservazione-e-il-suo-effetto-sullo-storage): L'impostazione che moltiplica il tuo disco.
:::

## Dimensiona la tua installazione

:::steps
1. Scopri quanta telemetria invii: i GB di log, metriche e tracce al giorno. Misurala su una piccola installazione, se puoi.
2. Decidi per quanti giorni conservarla. La conservazione moltiplica il disco di ClickHouse (vedi [Conservazione](#la-conservazione-e-il-suo-effetto-sullo-storage)).
3. Calcola il disco di ClickHouse con la [formula di storage](#formula-di-storage), poi quello di PostgreSQL e di Valkey dalle loro sezioni.
4. Trova la tua telemetria e la tua conservazione nei [livelli di partenza](#livelli-di-partenza), e imposta nei tuoi valori Helm il profilo `scale` e i volumi che indicano.
5. Attiva l'[alta disponibilità](#alta-disponibilità) per gli archivi che ne hanno bisogno, poi osserva l'uso reale e correggi.
:::

## Cosa fa crescere ogni archivio

In produzione OneUptime ha bisogno di tre archivi di dati. Ognuno cresce con qualcosa di diverso, quindi dimensionali in modo indipendente.

```mermaid title="Con cosa cresce ogni archivio"
flowchart TB
    Tel["Log, metriche,<br/>tracce"] -->|"velocità di<br/>ingestione ×<br/>conservazione"| CH[("ClickHouse")]
    State["Monitor,<br/>incidenti,<br/>utenti,<br/>code dei job"] -->|"numero di<br/>entità,<br/>cronologia<br/>e job"| PG[("PostgreSQL")]
    Work["Cache,<br/>contatori,<br/>lock"] -->|"attività"| VK[("Valkey")]
```

| Archivio | Cosa memorizza | Cosa ne determina la dimensione |
| --- | --- | --- |
| **ClickHouse** | Tutta la telemetria – log, metriche, tracce, eccezioni, profili | La telemetria: **velocità di ingestione × conservazione**. È circa il 95% del tuo storage e il costo principale. |
| **PostgreSQL** | Configurazione e stato – monitor, incidenti, avvisi, utenti, team, progetti, flussi di lavoro, pagine di stato, dashboard. Le code dei job in background | **Numero di entità e cronologia**, non il volume di telemetria. Cresce lentamente. Le sue scritture crescono con i job. |
| **Valkey** | Cache, contatori, lock e aggiornamenti in tempo reale | **Attività**: richieste, accessi e pagine aperte nello stesso momento. Legato alla memoria e modesto. Non è una fonte di verità. |

OneUptime non ha mai bisogno di un object storage (S3, MinIO) per funzionare. Con il chart Helm, ClickHouse può conservare la telemetria più vecchia in un tuo bucket S3, GCS o Azure, come suo livello freddo: vedi [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Anche i backup su object storage richiedono un bucket: il plugin Barman Cloud per CloudNativePG, oppure [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) per ClickHouse. Il backup CloudNativePG del chart (`postgresOperator.cnpg.backup`) crea snapshot dei volumi e non richiede alcun object storage. CloudNativePG non elimina mai i vecchi snapshot: rimuovili tu, altrimenti continuano ad accumularsi.

## ClickHouse – il fattore principale

Quasi tutto il tuo storage e gran parte della memoria vanno a ClickHouse, perché lì vive ogni riga di log, punto di metrica, span di traccia ed eccezione.

### Formula di storage

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

Il giorno in più è sul disco prima dell'eliminazione di ogni mezzanotte (vedi [Conservazione](#la-conservazione-e-il-suo-effetto-sullo-storage)). La compressione dipende dal segnale; i [livelli di partenza](#livelli-di-partenza) assumono 3, un mix di log e metriche:

| Segnale | Compressione tipica | Cosa la cambia |
| --- | --- | --- |
| Log | Circa 5:1 | I log si comprimono bene. |
| Metriche | Circa 2:1 | Un'alta **cardinalità** delle etichette gonfia disco e memoria più in fretta del volume grezzo. Mantieni bassa la cardinalità delle etichette. |
| Tracce | A metà tra i due | Gli attributi degli span che invii. |

### Esempio pratico

Una flotta di **10 cluster**, ognuno con circa 10 nodi e 100 pod che scrivono log a livello INFO, produce all'incirca **50–150 GB di log grezzi per cluster in 30 giorni** (circa 1,7–5 GB al giorno per cluster). Sull'intera flotta, aggiungendo metriche e tracce e dopo la compressione, prevedi all'incirca **5–15 GB al giorno di telemetria compressa**.

| Conservazione | Una replica | 2 repliche + 30% di margine |
| --- | --- | --- |
| 30 giorni | ~150–450 GB | **~0,4–1,2 TB** |
| 90 giorni | ~0,45–1,35 TB | **~1,2–3,5 TB** |

Lo storage cresce **in modo lineare con la conservazione**: una finestra di 90 giorni costa circa il triplo di una di 30.

Quando il server è in funzione, **Admin Dashboard → Integrità di OneUptime → Capacità** mostra quanto è pieno il disco di ClickHouse, i suoi ultimi 30 giorni e quando si riempirà, e gli amministratori principali ricevono un'email all'80%, o appena si prevede che si riempia entro 14 giorni, e di nuovo al 90%. Vedi [Disco di ClickHouse](/docs/self-hosted/clickhouse-disk).

### Memoria e tipo di disco

- **Usa NVMe o SSD.** La telemetria è pesante in scrittura, con raffiche di letture di aggregazione; ClickHouse fatica su dischi rotanti.
- **Dai a ClickHouse molta memoria.** Le query di aggregazione consumano molta memoria. Come regola pratica, dimensiona la memoria al 25–50% dei dati compressi *caldi* (interrogati di recente), con un minimo pratico di 16 GB per qualsiasi vera flotta di produzione.
- **Tieni sotto controllo la cardinalità delle metriche.** È la leva singola più importante sulla memoria e sul disco di ClickHouse. Imponi convenzioni di etichette a bassa cardinalità dove raccogli le metriche, e osserva il numero di serie attive.

## PostgreSQL – configurazione e stato

PostgreSQL memorizza la configurazione e lo stato operativo, non la telemetria, quindi cresce lentamente e resta piccolo rispetto a ClickHouse. Anche le installazioni grandi restano di solito nell'ordine delle decine di GB. Il volume predefinito da **25 Gi** basta per le installazioni piccole; prevedi 50–100 GB per quelle più grandi, con margine per la cronologia di incidenti e avvisi.

Contiene anche le code dei job in background di OneUptime: i risultati delle sonde, gli avvisi di reperibilità, le notifiche, i flussi di lavoro e i job pianificati. Ogni job è una riga che viene scritta quando è accodato, modificata quando un worker lo prende e quando finisce, ed eliminata più tardi. Le scritture di PostgreSQL crescono quindi con il numero di controlli che fanno i tuoi monitor: mettilo su un SSD. Ogni server che elabora le code tiene inoltre aperta una connessione, dalla quale viene a sapere dei nuovi job. Finché i worker stanno al passo, le code occupano poco spazio, perché ognuna conserva solo i suoi ultimi job terminati. Quando restano indietro, o nessun server elabora una coda, i suoi job si accumulano sul disco di PostgreSQL finché non vengono eseguiti: vedi [Quando nessun server elabora le code](/docs/self-hosted/architecture#quando-nessun-server-elabora-le-code).

Gli incidenti e gli avvisi risolti restano finché ogni progetto non sceglie per quanto tempo conservarli. Per sottoporre tutti i progetti a un limite, imposta **Conserva al massimo** in **Admin Dashboard → Impostazioni → Server → Conservazione dati**: consulta [Un limite per tutto il server](/docs/incidents/settings#un-limite-per-tutto-il-server).

Con molte repliche di app, worker e sonde, le connessioni al database possono esaurirsi prima dello storage. Ogni pod apre fino a 50 connessioni per impostazione predefinita, e il PostgreSQL incluso ne accetta 500. Proprio per questo il chart include un connection pooler **PgBouncer** opzionale (`pgbouncer.enabled`): attivalo per le installazioni con molte repliche.

## Valkey – cache, contatori e lock

Il livello di cache esegue [Valkey](https://valkey.io), il fork di Redis 7.2 con licenza BSD, come cache e per contatori come quelli dei limiti di frequenza, lock e aggiornamenti in tempo reale. Qualsiasi server compatibile con il protocollo Redis può sostituirlo, e il dimensionamento qui sotto vale in entrambi i casi. È **legato alla memoria**, e la persistenza è **disattivata per impostazione predefinita**: non è una fonte di verità e si può ricostruire. I job in background aspettano in PostgreSQL, quindi il loro accumulo non lo riempie; 2–8 GB di memoria bastano per la maggior parte delle installazioni. Il chart gli assegna un limite di memoria di 4 Gi e ne limita i dati al 75% di questo, 3 GiB (`valkey.maxmemory`), raggiunti i quali rifiuta le scritture. La sua politica di eviction è `noeviction`, quindi tieni d'occhio la memoria: quando è piena, nessuno può accedere.

## Calcolo dell'applicazione

Oltre agli archivi di dati, dimensiona i carichi di lavoro senza stato. Finché non imposti le loro `resources`, ognuno gira con **richieste piccole e un limite di memoria**: 4 Gi per l'app, ogni sonda e il suo `browser-runner`, 3 Gi per i worker e il telemetry writer, e 2 Gi per il gateway di ingresso, senza limite di CPU. Ciò che imposti nelle `resources` di un carico di lavoro sostituisce tutto questo, quindi imposta insieme le sue richieste e il suo limite. Ognuno gira con una replica, tranne il telemetry writer, che ne ha due.

| Carico di lavoro | Chiave dei valori | Cresce con |
| --- | --- | --- |
| App: dashboard, API e ingestione | `app` | Utenti, chiamate API e telemetria in ingresso |
| Worker, quando separati dall'app | `worker` | Telemetria ed elaborazione dei job in background |
| Sonda | `probes` | Il numero di monitor attivi |
| Gateway di ingresso | `nginx` | Il volume di richieste |
| Telemetry writer, quando attivato | `telemetryWriter` | Non con il carico: raggruppa ogni inserimento di telemetria in ClickHouse, quindi si dimensiona su ciò che ClickHouse può reggere |

Il limite di memoria del suo container (`resources.limits.memory`) è il massimo che ognuno può usare: Kubernetes termina e riavvia quello a cui ne serve di più. Alza il limite per dargli più memoria. Nessuno esegue più Node.js, quindi non c'è un heap da dimensionare, e `NODE_OPTIONS` non cambia nulla.

Il chart include **KEDA**, così app, worker, sonde e il Runner globale possono scalare in base alla coda arretrata. Attiva `keda.enabled` insieme al `keda.enabled` di ogni servizio (per esempio `app.keda.enabled`). Con un profilo `scale`, basta `keda.enabled` da solo per i worker, i worker critici, il telemetry writer e il livello di ingestione che il profilo esegue: il loro `keda.enabled` viene fornito non impostato, e `false` ne tiene uno fuori da KEDA. Su un cluster che non ha ancora KEDA, la stessa installazione lo porta con sé: vedi la [guida KEDA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md) del chart. I servizi che KEDA non gestisce possono usare invece un autoscaler basato su CPU o memoria (`autoscaling`).

Non devi configurare sessioni persistenti (sticky sessions) per le repliche dell'app. Una pagina apre i suoi aggiornamenti in tempo reale come un unico WebSocket: una sola richiesta, dopo la quale la connessione resta sul pod dell'app che le ha risposto. Su una rete che blocca i WebSocket, il browser ripiega sull'HTTP long-polling, le cui richieste devono arrivare tutte allo stesso pod dell'app, e il gateway di ingresso le tiene su uno solo: la sua risposta alla prima imposta il cookie `oneuptime_realtime_route`, che indica il pod dell'app che ha risposto, e le richieste successive della pagina vanno a quel pod finché è in esecuzione. Lo fa tramite i suoi pool di connessioni verso l'app: con `nginx.upstreamKeepalive.enabled: false` invia ogni richiesta a un pod qualsiasi dell'app, e il long-polling funziona solo con una replica dell'app. Se è il tuo ingress controller a inviare le richieste all'app al posto del gateway (`nginx.enabled: false`), configura lì l'affinità tramite cookie per `/realtime`.

## Eseguire molti monitor

Ogni worker di ogni sonda chiede ai pod dell'applicazione, a lotti, i monitor da controllare, e ogni monitor in scadenza va a esattamente uno di loro. Tutti i monitor controllati ogni minuto scadono insieme all'inizio di ogni minuto, quindi conta la rapidità con cui vengono distribuiti i monitor di un minuto intero. Quelli controllati meno spesso hanno ciascuno il proprio minuto nel loro intervallo, quindi un minuto ne porta solo una parte: vedi [Quando controllano le sonde](/docs/monitor/criteria-and-statuses#quando-controllano-le-sonde). I numeri qui sotto sono stati misurati prima di allora, con 39.700 monitor (28.200 controllati ogni minuto e 11.500 ogni cinque minuti, tutti nello stesso) su una sonda di 20 repliche, con ogni istruzione del database resa 50 o 100 ms più lenta che su una macchina scarica, come su un database occupato.

### Distribuire i monitor in lotti più grandi

Alza il limite di prelievo di ogni sonda (`monitorFetchLimit` nel chart Helm, altrimenti `PROBE_MONITOR_FETCH_LIMIT`) da 10 a 50. Ogni richiesta distribuisce allora cinque volte più monitor a un costo all'incirca uguale. Con tre pod dell'applicazione e istruzioni più lente di 50 ms, i 28.200 monitor di ogni minuto sono stati distribuiti entro 19 secondi, contro 44 con un limite di 10, e i 39.700 in scadenza ogni cinque minuti entro 19 secondi, contro 57. Una replica della sonda esegue allora fino a worker × limite di prelievo controlli insieme, 150 con 3 worker: dalle la memoria per farlo, o aggiungi repliche.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### Lasciare il limite di pianificazione al valore predefinito

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) indica quante richieste delle sonde ogni pod dell'applicazione esegue insieme: un quinto del suo pool del database, 10 su 50. Ogni pod ha il suo, quindi i pod dell'applicazione che aggiungi portano il loro. Con tutti i 39.700 in scadenza insieme e istruzioni più lente di 100 ms, una sonda ha ricevuto 313 monitor al secondo da un pod dell'applicazione, 659 da tre e 763 da sei, e alzare il limite a 20 ha aggiunto il 7%. Una sonda da sola può usare tutti i posti di un pod, e le sonde in concorrenza se li dividono in modo equo. Le esecuzioni di Test Monitor hanno 2 posti propri, così un test raggiunge una sonda entro il suo ciclo di dieci secondi, per quanto siano occupati i monitor. Alza il limite solo se le richieste delle sonde continuano ad aspettare un posto mentre il database ha margine, e alza con esso il pool del database del pod.

### Una sonda o molte

Metti ogni monitor sulle sonde da cui deve controllare. Ogni monitor in scadenza va a una sola replica della sua sonda, per quante repliche chiedano insieme, quindi una sonda con molte repliche tiene il passo quanto molte sonde. Quando i monitor sono in ritardo e nessuna richiesta aspetta un posto, mancano sonde: aggiungi repliche, o lascia che KEDA scali ogni sonda in base ai monitor che ha in scadenza.

### Scalare su ciò che le sonde aspettano

`/metrics/probe-scheduling`, sulla porta dell'applicazione, somma la vista di ogni pod dell'applicazione sull'ultimo minuto. Scala i pod dell'applicazione sul suo `queueDepth` con KEDA, oltre che su CPU e memoria, e invia un avviso quando i monitor vengono distribuiti in ritardo:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| Campo | Cosa indica |
| --- | --- |
| `queueDepth` | Le richieste delle sonde che aspettano un posto adesso, su tutti i pod dell'applicazione. Sopra 0 per minuti: aggiungi pod dell'applicazione. |
| `slotWaitP95Ms` | Quanto le richieste hanno aspettato un posto, sul pod dell'applicazione più occupato. |
| `refusalsPerMinute` | Le richieste delle sonde a cui il server ha risposto di essere occupato. |
| `reconnectsAskedPerMinute` | Le risposte che hanno chiesto alla connessione di una sonda di riconnettersi, così che la sua richiesta successiva possa andare a un altro pod dell'applicazione: poche al secondo mentre un pod dell'applicazione è in arretrato. Sopra 0 per minuti: aggiungi pod dell'applicazione. |
| `dispatchLagP95Seconds` | Con quanto ritardo i monitor sono stati distribuiti, dal momento in cui il loro intervallo li ha fatti scadere. Vicino al tuo intervallo più breve mentre nessuna richiesta aspetta: aggiungi repliche delle sonde. |
| `monitorsLateByAnIntervalPerMinute` | I monitor distribuiti con un intero intervallo di ritardo: controlli saltati. |
| `monitorTestWaitP95Seconds` | Quanto le esecuzioni di Test Monitor hanno aspettato una sonda. |

## Livelli di partenza

Trova la telemetria che invii al giorno e per quanto tempo la conservi, poi imposta nei tuoi valori Helm il profilo `scale` e i volumi della riga. Un volume indicato come "del profilo" è quello che il profilo dà a una nuova installazione; imposta tu gli altri, come `clickhouse.persistence.size` e `postgresql.primary.persistence.size`. La [pagina sul dimensionamento](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) del chart Helm ha la stessa tabella, con tutto ciò che esegue ogni profilo.

| Telemetria al giorno, prima della compressione | Conservata per | `scale` | Volume di ClickHouse | Volume di PostgreSQL | Richieste dei pod, almeno | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Fino a 7 GB | 15 giorni | `small` | 50Gi, del profilo | 25Gi, del profilo | 2,0 CPU, 4,1 GiB | `docker-compose.yml` |
| Fino a 7 GB | 30 giorni | `small` | 100Gi | 25Gi, del profilo | 2,0 CPU, 4,1 GiB | `docker-compose.yml` |
| Fino a 30 GB | 15 giorni | `medium` | 200Gi, del profilo | 100Gi, del profilo | 9,9 CPU, 19,8 GiB | `docker-compose.yml` e `docker-compose.scale.yml` |
| Fino a 30 GB | 30 giorni | `medium` | 400Gi | 100Gi, del profilo | 9,9 CPU, 19,8 GiB | `docker-compose.yml` e `docker-compose.scale.yml` |
| Fino a 30 GB | 90 giorni | `medium` | 1200Gi | 100Gi, del profilo | 9,9 CPU, 19,8 GiB | `docker-compose.yml` e `docker-compose.scale.yml` |
| Fino a 100 GB | 30 giorni | `large` | 1Ti su ciascuno dei 2 shard, del profilo | 500Gi, del profilo | 44,3 CPU, 131,3 GiB | Nessuno |
| Fino a 100 GB | 90 giorni | `large` | 2Ti su ciascuno dei 2 shard | 500Gi, del profilo | 44,3 CPU, 131,3 GiB | Nessuno |
| Fino a 400 GB | 90 giorni | `petabyte` | 4Ti su ciascuno dei 4 shard, del profilo | 2Ti, del profilo | 119,0 CPU, 348,0 GiB | Nessuno |

I volumi di ClickHouse vengono dalla [formula di storage](#formula-di-storage), non da un'installazione misurata: osserva il tuo disco e correggi, come dice [Misura prima di impegnarti](#misura-prima-di-impegnarti). Le righe `large` e `petabyte` richiedono `highAvailability: true` su una nuova installazione: esegue ClickHouse sull'operatore Altinity, con gli shard del profilo e due repliche di ciascuno. I loro volumi sono quelli di ogni replica, impostati come `clickhouseOperator.altinity.persistence.size`, e quelli di PostgreSQL come `postgresOperator.cnpg.persistence.size`.

Le richieste sono ciò che richiedono i pod di OneUptime e i database integrati con il minor numero di pod, prima che l'autoscaling ne aggiunga. Con `highAvailability`, gli operatori eseguono i database in più pod, ciascuno con le proprie richieste: tre istanze PostgreSQL, due repliche di ogni shard di ClickHouse e tre nodi ClickHouse Keeper. Docker Compose esegue tutto su un solo server, quindi arriva fino a `medium`, con i file indicati dalla riga (vedi [Docker Compose](/docs/installation/docker-compose)).

Un profilo dimensiona solo i volumi nuovi. Per un'installazione che ha già i suoi volumi, imposta la dimensione maggiore ed esegui `helm upgrade`: il chart fa crescere ogni volume sul posto, dove la sua storage class lo consente.

Ogni pod che riceve telemetria la scrive anche in un log sul disco del proprio nodo finché ClickHouse non l'ha memorizzata. Se i nodi hanno dischi piccoli o lenti, dai a quel log un volume: imposta `telemetryWal.volume` del chart su `claim`, con una `telemetryWal.storageClass` più veloce, oppure su `memory`. La [pagina di configurazione](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log) del chart li confronta.

Questi livelli dimensionano il backend di OneUptime. L'agent che installi su ogni cluster monitorato è trattato nella pagina [Agent Kubernetes](/docs/telemetry/kubernetes-agent), che mostra anche come ridurre il volume di dati che invia.

## Alta disponibilità

Gli archivi di dati integrati nel chart girano per impostazione predefinita come **istanze singole**, con ogni profilo `scale`. Su una nuova installazione, `highAvailability: true` rende altamente disponibili PostgreSQL e ClickHouse con una sola impostazione:

| Archivio | Per l'alta disponibilità |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` lo esegue sull'operatore [CloudNativePG](https://cloudnative-pg.io) incluso (`postgresOperator.cnpg.enabled`) con **3 istanze** (`postgresOperator.cnpg.instances`): un primario e due hot standby, con failover automatico. |
| **ClickHouse** | `highAvailability: true` lo esegue sull'operatore [Altinity](https://github.com/Altinity/clickhouse-operator) incluso (`clickhouseOperator.altinity.enabled`) con **2 o più repliche per shard** (`clickhouseOperator.altinity.cluster.replicasCount`). Il suo ClickHouse Keeper incluso gira su **3 nodi** per il quorum. Aggiungi shard (`shardsCount`) quando il disco o la memoria di un nodo diventano il limite. |
| **Valkey** | Il chart non replica Valkey: la cache resta un **singolo pod**. Per una cache con failover, punta OneUptime a un tuo Redis o Valkey con Sentinel (`externalValkey.sentinel`), oppure all'endpoint primario di un servizio gestito (`externalValkey`), non a uno in modalità cluster. |

> [!WARNING]
> `highAvailability: true` non sposta alcun dato. Su un'installazione esistente, i database a istanza singola restano dove sono, e le note di installazione stampano l'aggiornamento che sposta ciascuno sul suo operatore, come descrivono le guide del chart – per [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) e per [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). Attivare tu uno dei due operatori avvierebbe un database nuovo e vuoto, quindi il chart lo rifiuta finché i dati non sono stati spostati.

## La conservazione e il suo effetto sullo storage

La conservazione della telemetria è un **TTL di ClickHouse contato in giorni**. Ogni edizione ha il valore predefinito del progetto, in **Impostazioni del progetto > Telemetria e APM > Conservazione dei dati** (**Conservazione predefinita (giorni)**); se non è impostato nulla, è di 15 giorni. L'[Enterprise Edition](/docs/self-hosted/enterprise) aggiunge sostituzioni: per segnale (log, tracce, metriche, profili), per gravità del log e stato della traccia, e per servizio o risorsa.

Log, metriche, tracce, eccezioni e profili vengono eliminati un giorno alla volta, alla prima mezzanotte (ora del server ClickHouse) dopo la fine della loro conservazione, il che evita a ClickHouse di riscrivere ogni giorno di dati a intervalli di poche ore mentre scade. Ogni conservazione fa il suo corso: le tracce con errori conservate per 90 giorni non tengono sul disco il resto delle tracce del loro giorno. Poco prima di mezzanotte, sul disco resta ancora fino a un giorno in più della finestra di conservazione: dimensiona log, metriche, tracce, eccezioni e profili per **giorni di conservazione + 1**.

Poiché la conservazione moltiplica lo storage di ClickHouse, decidila prima di dimensionare il disco. Per conservare la telemetria più vecchia su uno storage più economico, il chart Helm può spostarla in un tuo bucket S3, GCS o Azure man mano che ClickHouse riempie il suo volume: vedi [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Per una conservazione pluriennale a fini di conformità, estendi la finestra di conservazione e dimensiona di conseguenza lo storage di ClickHouse, o il suo bucket, oppure esporta in un archivio esterno di tua scelta.

## Misura prima di impegnarti

Il volume di telemetria varia enormemente con la verbosità dei log delle applicazioni, il numero di namespace, l'intervallo di scrape e il fatto che il logging DEBUG sia attivo da qualche parte. Considera i livelli qui sopra come punti di partenza: **raccogli dati dal tuo ambiente per almeno quattro settimane**, misura i GB reali al giorno per ogni segnale, poi dimensiona conservazione e storage su dati reali.

Quando OneUptime è in esecuzione, **Admin Dashboard → Integrità di OneUptime → Capacità** lo misura per te, in **Piano di capacità**. Somma la telemetria occupata in ciascuno degli ultimi 30 giorni, calcola dove si assesta il disco di ClickHouse e legge i controlli di capacità. I livelli qui sopra dicono da dove partire, non quanto un profilo regge al massimo. Il piano li segue solo dove non è stato scelto alcun profilo; ne indica uno più grande appena qualcosa sul server è al limite: una soglia quasi raggiunta, o telemetria rifiutata perché arriva più velocemente di quanto ClickHouse la salvi. Dice che cosa ha misurato e su quali giorni, e stampa la modifica: su Kubernetes, un `helm upgrade` che imposta `scale` e, quando il volume di ClickHouse non ha spazio per una volta e mezza la dimensione a cui si assestano i suoi dati, la dimensione del volume; su Docker Compose, le righe di `config.env` da aggiungere prima di `npm start`.

## Passaggi successivi

:::cards
- [Docker Compose](/docs/installation/docker-compose): Requisiti per un'installazione su un singolo server.
- [Architettura self-hosted](/docs/self-hosted/architecture): Come si combinano i componenti.
- [Agent Kubernetes](/docs/telemetry/kubernetes-agent): Il collector che invia la telemetria di un cluster.
- [Enterprise Edition](/docs/self-hosted/enterprise): Le sostituzioni della conservazione e le altre funzionalità Enterprise.
:::
