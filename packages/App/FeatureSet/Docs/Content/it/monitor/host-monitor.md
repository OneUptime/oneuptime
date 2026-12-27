# Monitor host

Un monitor host sorveglia una macchina – CPU, memoria, dischi, carico e processi – e vi avvisa quando è satura o si sta riempiendo. Legge le metriche OpenTelemetry `system.*` che un OpenTelemetry Collector invia dall'host, gli stessi dati mostrati dal prodotto **Host**, quindi niente viene sondato dall'esterno.

:::cards
- [Creare il monitor](#creare-un-monitor-host): Sei passaggi nella dashboard.
- [Modelli](#modelli-di-avviso-pronti): Undici avvisi pronti per un host silenzioso o riavviato, CPU, memoria, swap, disco, inode, carico, processi, unità systemd non riuscite e servizi Windows fermi.
- [Metriche](#metriche-raccolte): Le metriche dell'host su cui potete avvisare, e le loro unità.
- [Host o Server / VM?](#monitor-host-o-monitor-server-vm): Quale dei due monitor per macchine usare.
- [Più dischi](#host-con-più-dischi): Un monitor per tutti i dischi, un incidente per disco.
:::

## Come funziona

Sull'host viene eseguito un OpenTelemetry Collector con il receiver `hostmetrics`. Ogni 30 secondi legge i valori di CPU, memoria, disco, rete, carico e processi dell'host e li invia a OneUptime tramite OTLP. I primi dati di un host lo registrano in **Host**.

Un monitor host è legato a un host. Ogni minuto esegue la sua query sulle metriche di quell'host e confronta il risultato con i suoi criteri.

```mermaid title="Da un host all'incidente"
flowchart TB
    subgraph host["Il vostro host"]
        direction LR
        system["CPU, memoria e dischi"] --> collector["OpenTelemetry Collector"]
    end
    collector -->|"metriche di sistema tramite OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"primi dati"| registered["Host registrato"]
    oneuptime --> monitor["Monitor host"]
    monitor -->|"ogni minuto"| criteria{"Criteri soddisfatti?"}
    criteria -->|"sì"| incident["Incidente o avviso"]
    criteria -->|"no"| online["Monitor online"]
```

### Monitor host o monitor Server / VM?

OneUptime ha due monitor per le macchine. Possono funzionare sullo stesso host.

| | Monitor host | Monitor Server / VM |
| --- | --- | --- |
| **Agente** | Un OpenTelemetry Collector con il receiver `hostmetrics` | L'agente di infrastruttura OneUptime |
| **Dati** | Le metriche OpenTelemetry `system.*` e `process.*`, le stesse mostrate nei grafici delle pagine **Host** | Un report di stato che l'agente invia al monitor |
| **Criteri** | Soglie o rilevamento delle anomalie su qualsiasi query di metriche o formula | Controlli integrati come l'utilizzo di CPU, memoria e disco |
| **Configurazione** | Installare il collector; l'host si registra da solo | Creare il monitor, poi dare la sua chiave segreta all'agente |

Usate il monitor host quando l'host invia già dati OpenTelemetry, o quando volete log e metriche più ricchi dallo stesso collector. Vedete [Monitor server / VM](/docs/monitor/server-monitor) per l'altro.

## Prima di iniziare

- **Eseguite un OpenTelemetry Collector sull'host** con il receiver `hostmetrics`. Il modo più rapido è [Host](/docs/telemetry/hosts): un comando installa il collector e OneUptime lo configura. [Collector OpenTelemetry sull'host](/docs/telemetry/host-otel-collector) copre Linux, macOS e Windows, e **Prodotti → Infrastruttura → Host → Documentazione** fornisce una configurazione pronta.
- **Attivate le metriche di utilizzo.** `system.cpu.utilization`, `system.memory.utilization` e `system.filesystem.utilization` sono facoltative nel receiver, e i modelli di CPU, memoria e filesystem ne hanno bisogno. La configurazione della dashboard le attiva.
- **Verificate che l'host sia registrato.** Compare in **Prodotti → Infrastruttura → Host → Tutti gli host**, con il nome del suo `host.name`, appena arrivano i suoi primi dati.

## Creare un monitor host

:::steps
### Iniziare un nuovo monitor

Andate in **Monitor** e fate clic su **Crea monitor**.

### Scegliere il tipo Host

In **Tipo di monitor**, fate clic su **Altri tipi di monitor** e scegliete **Host** in **Infrastruttura**. Inserite un **Nome** – viene usato nei titoli di incidenti e avvisi – e fate clic su **Avanti**.

### Scegliere la macchina

In **Host Monitor Configuration**, scegliete la macchina da **Host**. Ogni host che ha inviato dati è nell'elenco. Una volta scelto, una riga sotto il campo dice se arrivano dati. **Aggiungi host** apre i passi di configurazione con le vostre chiavi già inserite, che attendono i primi dati.

### Scegliere cosa sorvegliare

Un nuovo monitor parte da **Host Stopped Reporting**, in **Su cosa avvisare**. Per controllare altro:

- **Cambia** – scegliete un altro [modello](#modelli-di-avviso-pronti). Imposta la metrica, l'aggregazione, l'intervallo di tempo e le soglie, e sostituisce i criteri più sotto con i propri. Potete comunque cambiare l'**Intervallo di tempo**.
- **Custom Metric** (in **Altri campi**) – scegliete una metrica da **Host Metric**, poi impostate **Aggregazione** e **Intervallo di tempo**.
- **Avanzato** (in **Altri campi**) – costruite voi query e formule in **Seleziona metriche**, per esempio un filtro su `state` o un raggruppamento per `mountpoint`.

### Rivedere i criteri

Aprite ogni criterio in **Criteri** e verificatene **Metrica**, **Aggregazione**, **Condizione** e **Soglia**. Un modello li compila. Con **Custom Metric** o **Avanzato**, il monitor parte con i [criteri predefiniti](#criteri-predefiniti), che notano solo una metrica che non invia dati, quindi impostate la vostra soglia.

### Creare il monitor

Fate clic su **Crea monitor**. OneUptime apre la pagina del monitor e lo valuta ogni minuto. Gli incidenti e gli avvisi che genera compaiono anche nelle pagine **Incidenti** e **Avvisi** dell'host.
:::

> [!TIP]
> Per configurare più modelli alla volta, aprite l'host da **Prodotti → Infrastruttura → Host** e andate in **Raccomandazioni**. Scegliete i modelli che volete, scegliete chi viene avvisato, e OneUptime crea un monitor per modello.

## Impostazioni del monitor

| Campo | Scheda | Cosa fa |
| --- | --- | --- |
| **Host** | Tutte | Obbligatorio. Limita ogni query al `resource.host.name` dell'host. |
| **Host Metric** | Custom Metric | Una metrica del [catalogo](#metriche-raccolte), raggruppata in CPU, memoria, disco, rete, carico e processi. |
| **Aggregazione** | Custom Metric | Come vengono combinati i campioni: **Media**, **Massimo**, **Minimo**, **Somma** o **Conteggio**. Parte dall'aggregazione abituale della metrica. |
| **Intervallo di tempo** | Tutte | La finestra mobile che la query legge, da **Past 1 Minute** a **Past 365 Days**. Un nuovo monitor parte da **Past 1 Minute**; i modelli impostano la propria. |
| **Seleziona metriche** | Avanzato | Il costruttore di query: **Metrica**, **Aggrega per**, **Filtra per attributi**, **Raggruppa per**, più **Aggiungi metrica** e **Aggiungi formula** per combinare le query. |

## Modelli di avviso pronti

L'elenco di **Su cosa avvisare** offre undici modelli. Ognuno costruisce un monitor completo: una query, un criterio che scatta e uno che ripristina. Le soglie sono punti di partenza modificabili.

Un criterio scatta solo quando la condizione vale per ogni minuto della sua finestra, e si ripristina il 10% oltre la soglia, così un valore che oscila sul limite non cambia stato di continuo.

| Modello | Gravità | Sorveglia | Scatta quando | Si ripristina quando |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Critico | `system.memory.usage`, Count, ultimi 10 minuti | Nessun dato per tutta la finestra | I dati tornano ad arrivare |
| Host Restarted | Avviso | `system.uptime`, Min, ultimi 5 minuti | Un valore è sotto 600 (dieci minuti) | Ogni valore è a 660 o più |
| High CPU Utilization | Avviso | `system.cpu.utilization` per gli stati `user` e `system`, sommati e mostrati come percentuale, ultimi 5 minuti | Sopra l'80% | Al 72% o meno |
| High Memory Utilization | Avviso | `system.memory.utilization` per lo stato `used`, come percentuale, ultimi 5 minuti | Sopra l'85% | Al 76,5% o meno |
| High Swap Usage | Avviso | `system.paging.usage` per gli stati `used` e `free`, usato diviso per usato più libero, come percentuale, ultimi 5 minuti | Sopra l'80% | Al 72% o meno |
| High Filesystem Usage | Critico | `system.filesystem.utilization`, Max per `mountpoint` e `device`, come percentuale, ultimi 5 minuti | Sopra il 90% | All'81% o meno |
| Running Out of Inodes | Critico | `system.filesystem.inodes.usage` per gli stati `used` e `free`, usato diviso per usato più libero, per `mountpoint` e `device`, come percentuale, ultimi 5 minuti | Sopra il 90% | All'81% o meno |
| High Load Average (1m) | Avviso | `system.cpu.load_average.1m`, Avg, ultimi 5 minuti | Sopra 4 | A 3,6 o meno |
| High Process Count | Avviso | `system.processes.count`, Max, ultimi 5 minuti | Sopra 2000 | A 1800 o meno |
| Systemd Unit Failed | Avviso | `systemd.unit.state` con `systemd.unit.active_state = failed`, Max per `resource.systemd.unit.name`, ultimi 5 minuti | Sopra 0 | A 0 o meno |
| Windows Service Stopped | Avviso | `windows.service.status` con `startup_mode = auto_start`, Max per `name`, ultimi 5 minuti | Diverso da 4 (in esecuzione) | A 4 |

**Gravità** è l'etichetta che mostra il selettore. L'incidente e l'avviso creati da un modello partono dalla gravità di incidente e di avviso più alta del vostro progetto; cambiatele nei criteri.

- **Host Stopped Reporting** scatta quando dall'host non arriva nulla per dieci minuti: la macchina è giù o irraggiungibile, oppure il suo collector si è fermato, ha perso la connessione a OneUptime o si è visto revocare il token. Si risolve quando i dati tornano ad arrivare. Quando i dati smettono di arrivare, gli altri modelli non hanno nulla da confrontare e mantengono il loro ultimo stato, quindi è questo il modello che ve lo segnala. Per un host che una [sonda legge](/docs/telemetry/hosts-agentless) meno spesso di ogni 5 minuti, scatta quando mancano due letture di seguito, e un controllo tra due letture non cambia nulla.
- **Host Restarted** scatta al primo rapporto dopo un avvio: l'host è attivo da meno di dieci minuti. Legge `system.uptime` dallo scraper `system` del collector, che le configurazioni predefinite di OneUptime attivano, e si risolve da sé circa un quarto d'ora dopo l'avvio, quando ogni valore della sua finestra di cinque minuti arriva ad almeno undici minuti. Un host giù fa scattare invece **Host Stopped Reporting**.
- **CPU** è il tempo occupato (`user` più `system`), lo stesso valore mostrato nei grafici della **Panoramica** dell'host. Attesa I/O e steal sono esclusi.
- **Memoria** esclude i buffer e la cache delle pagine, quindi un host occupato soprattutto dalla cache non la fa scattare.
- **Swap** è lo swap usato diviso per usato più libero, su tutti i dispositivi di swap, come lo mostrano `free` e `swapon`. Un host senza swap non ne riporta e non scatta mai.
- **Filesystem** apre un incidente per ogni mount. I pseudo-filesystem in sola lettura, come i mount snap `squashfs` o `devfs` di macOS, sono sempre pieni al 100%: le configurazioni del collector di OneUptime li lasciano fuori dallo scraper `filesystem` con `exclude_fs_types`, e una configurazione vostra ha bisogno dello stesso.
- **Inode** apre un incidente per ogni mount, come **Filesystem**. Quando un filesystem esaurisce gli inode non si può più creare alcun file, per quanto spazio libero ci sia. Un filesystem senza una propria tabella degli inode, come btrfs, non ne riporta e non scatta mai.
- **Media di carico** è una lunghezza grezza della coda di esecuzione, non divisa per il numero di core: 4 è saturazione su un host a 2 core e routine su uno a 32 core, quindi alzatela sugli host grandi.
- **Numero di processi** confronta il singolo stato di processo più grande (`running`, `sleeping`, …), non il totale dell'host, quindi non corrisponderà a un elenco dei processi. Lo scraper dei processi riporta su Linux, macOS e BSD, non su Windows.
- **Systemd Unit Failed** apre un avviso per ogni servizio systemd nello stato `failed`, dal receiver `systemd` del collector, che la configurazione predefinita di OneUptime legge sugli host Linux con systemd. Si risolve quando l'unità torna a funzionare o quando `systemctl reset-failed` la azzera.
- **Windows Service Stopped** apre un avviso per ogni servizio con tipo di avvio **Automatico** che non è in esecuzione da cinque minuti, dal receiver `windows_service` del collector, che la configurazione predefinita di OneUptime legge sugli host Windows. Si risolve quando il servizio torna in esecuzione, o quando viene impostato su **Manuale** o **Disabilitato**. I servizi che si fermano da soli, come i programmi di aggiornamento, sono esclusi: il filtro del monitor su `name` li elenca, e vi si può aggiungere qualsiasi altro servizio da ignorare.

## Dispositivi Android

A un host il cui sistema operativo è Android, come un chiosco o un terminale POS su cui gira l'[agent Android](/docs/telemetry/android-agent), vengono proposti modelli propri, che leggono ciò che invia l'agent, insieme a Host Stopped Reporting, Host Restarted e High Memory Utilization. Non gli vengono proposti i modelli su ciò che un dispositivo non invia mai, come swap, inode, carico o unità systemd.

| Modello | Gravità | Sorveglia | Scatta quando | Si ripristina quando |
| --- | --- | --- | --- | --- |
| Device Unplugged | Avviso | `android.battery.plugged`, Max, ultimi 10 minuti | Il dispositivo funziona a batteria per tutta la finestra | È di nuovo alimentato dalla rete |
| Low Battery | Avviso | `hw.battery.charge`, Min, come percentuale, ultimi 5 minuti | Sotto il 20% | Al 20% o più |
| Device Overheating | Avviso | `android.thermal.status`, Max, ultimi 5 minuti | 3 (grave) o peggio | Sotto 3 |
| Restart Loop | Critico | `android.boot.recent_count`, Max, ultima ora | Un valore è 3 o più | Ogni valore è sotto 3 |
| Storage Nearly Full | Critico | `system.filesystem.utilization`, Max per `mountpoint`, come percentuale, ultimi 5 minuti | Sopra il 90% | Al 90% o meno |
| Security Patch Out of Date | Avviso | `android.os.security_patch.age`, i giorni trascorsi dal livello patch di sicurezza del dispositivo, Min, ultima ora | Più di 90 giorni per tutta la finestra | Una lettura di 90 giorni o meno, una volta aggiornato il dispositivo |
| High CPU Utilization | Avviso | `system.cpu.utilization` per lo stato `idle`, occupato come 1 meno inattivo, come percentuale, ultimi 5 minuti | Sopra l'80% | All'80% o meno |

High CPU Utilization viene proposto quando il dispositivo segnala l'uso della CPU, il che su Android 8 e successivi richiede che l'agent sia il proprietario del dispositivo. L'avviso di un dispositivo Android inizia con comandi adb da eseguire per primi, come `adb shell dumpsys battery`, `adb shell getprop sys.boot.reason` o `adb shell getprop ro.build.version.security_patch`, invece che con i comandi shell di un server.

## Metriche raccolte

L'elenco **Host Metric** offre queste metriche. Ognuna porta `resource.host.name`, che è il modo in cui il monitor limita le sue query a un host. Scelta lì, la CPU conta lo stato `user`, l'uso di memoria e file system lo stato `used`, e file system e processi danno una serie per punto di mount e per stato.

> [!IMPORTANT]
> Le metriche di utilizzo sono un rapporto da 0 a 1, non una percentuale: usate `0.8` per l'80% in una soglia sulla metrica grezza. I modelli convertono in percentuale con una formula, quindi le loro soglie indicano 80, 85 e 90.

### CPU

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `system.cpu.utilization` | ratio | Quota del tempo di CPU in ciascuno `state` (`user`, `system`, `idle`, …). Filtrate su `state`: una media su tutti gli stati non raggiunge mai una soglia utile. |
| `process.cpu.utilization` | ratio | Utilizzo della CPU di ogni processo dell'host. |

### Memoria

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `system.memory.utilization` | ratio | Quota della memoria fisica in ciascuno `state` (`used`, `free`, `cached`, …). Filtrate su `state = used` per la memoria in uso. |
| `system.memory.usage` | bytes | Utilizzo della memoria in byte. |

### Disco

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `system.filesystem.utilization` | ratio | Quota della capacità di ogni filesystem in uso, per `mountpoint` e `device`. |
| `system.filesystem.usage` | bytes | Utilizzo del filesystem in byte. |

### Rete

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `system.network.io` | bytes | Byte ricevuti e inviati. Un contatore sull'intera vita. |

### Carico

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `system.cpu.load_average.1m` | count | Media di carico dell'ultimo minuto. |
| `system.cpu.load_average.5m` | count | Media di carico degli ultimi 5 minuti. |
| `system.cpu.load_average.15m` | count | Media di carico degli ultimi 15 minuti. |

### Processi

| Metrica | Unità | Descrizione |
| --- | --- | --- |
| `system.processes.count` | count | Processi sull'host, una serie per `status` di processo. |

Il costruttore di query di **Avanzato** elenca tutte le metriche inviate dall'host, non solo queste.

## Criteri di monitoraggio

Un criterio confronta una delle query o formule del monitor con una soglia. I criteri di un monitor host non hanno un **Tipo di filtro**: ogni regola controlla il valore della metrica, con questi campi.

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

## Host con più dischi

Un solo monitor host copre ogni disco che l'host riporta. I modelli High Filesystem Usage e Running Out of Inodes raggruppano la loro query per `mountpoint` e `device`, quindi il monitor controlla ogni disco separatamente e apre un incidente per disco: un secondo disco che si riempie non resta nascosto dietro l'incidente aperto del primo.

| Dove | Cosa mostra per ogni disco |
| --- | --- |
| La pagina **Metriche** del monitor | Una linea per disco, con il nome del suo `mountpoint` e del suo `device`. |
| La pagina **Panoramica** del monitor | **Serie** elenca ogni disco letto dall'ultimo controllo: il suo ultimo valore, i criteri che soddisfa e il suo incidente o avviso aperto. |
| **Log di monitoraggio** | La colonna **Osservato** conta le serie lette da ogni controllo: una per disco. |
| **Incidenti** e **Avvisi** | Uno per disco, che indica il mount e il dispositivo del disco. |
| La scheda **Filesystem** dell'host | Ogni disco che il collector riporta, qualunque cosa sorveglino i vostri monitor. |

Ogni criterio viene controllato per ogni disco:

- Finché l'incidente di un disco è aperto, il criterio che l'ha aperto non ne apre altri per quel disco. Un altro disco che lo soddisfa apre il proprio.
- Un disco che soddisfa due criteri sulla stessa metrica, come uno sopra il 98% e un altro sopra il 90%, riceve un solo incidente, dal primo dei due nell'elenco. Mettete per primo il più restrittivo. Criteri su metriche diverse aprono ciascuno il proprio incidente per il disco.
- L'incidente di un disco si risolve quando quel disco smette di soddisfare il criterio che l'ha aperto, qualunque cosa facciano gli altri dischi.
- Il monitor ha un solo stato. Un criterio che lo porta a un altro stato, come **Offline**, lo imposta non appena un disco lo soddisfa. Il criterio che riporta il monitor al suo **Stato predefinito del monitor** attende i dischi che hanno soddisfatto un criterio del genere, e corrisponde quando ciascuno di essi lo soddisfa, qualunque cosa facciano gli altri dischi. Così un disco che scende dal 96% all'89% tiene il monitor **Offline** finché non è all'81% o sotto, il margine di ripristino del 10%, anche se il suo incidente si risolve non appena non è più sopra il 90%. **Serie** mostra quel disco come **Mantiene lo stato**. Un disco che non viene più riportato smette di mantenere lo stato.

Per sorvegliare solo alcuni dischi, aprite **Avanzato** e, nella query in **Seleziona metriche**, aggiungete con **Filtra per attributi** un filtro su `mountpoint`: **è uno tra** i dischi da sorvegliare, oppure **non è nessuno tra** i dischi da escludere. Mantenete il **Raggruppa per**, e scrivete ogni disco come lo mostra la scheda **Filesystem**, per esempio `C:` o `/var`. Per smettere del tutto di raccogliere un disco, così che esca anche dalle pagine dell'host, impostate `include_mount_points` o `exclude_mount_points` sullo scraper `filesystem` del collector ([Metriche dell'host](/docs/telemetry/host-otel-collector#metriche-dellhost)).

## Risoluzione dei problemi

:::details L'host non è nell'elenco Host
Gli host si registrano da soli a partire dai dati del collector, che richiedono un `host.name` e il tipo di sistema operativo dell'host: entrambi provengono dal processore `resourcedetection` del collector. Verificate che il collector sia in esecuzione e che l'host compaia in **Prodotti → Infrastruttura → Host → Tutti gli host**. [Collector OpenTelemetry sull'host](/docs/telemetry/host-otel-collector) copre la configurazione.
:::

:::details Una soglia di CPU o di memoria non scatta mai
Le metriche di utilizzo sono rapporti che arrivano al massimo a `1.0`, quindi una soglia scritta a mano di `80` non viene mai superata: usate `0.8`, oppure partite da un modello, che converte in percentuale. Filtrate anche su `state`: `user` e `system` per la CPU, `used` per la memoria. Una media su tutti gli stati resta vicina a 1 diviso il numero di stati.
:::

:::details Gli incidenti scattano per l'host sbagliato
Il monitor limita ogni query a `resource.host.name` uguale all'host che avete scelto. Gli host che comunicano lo stesso `host.name` confluiscono in un'unica serie, quindi date a ogni host un nome univoco.
:::

:::details High Filesystem Usage scatta per un mount sempre pieno
I pseudo-filesystem in sola lettura, come i mount loop snap `squashfs` sotto `/snap` o `devfs` di macOS, sono pieni al 100% per progettazione e non si riprendono mai. Le configurazioni che OneUptime esegue e distribuisce li lasciano fuori con `exclude_fs_types`; una configurazione vostra, o una Configurazione del collector creata prima che lo facessero, ha bisogno dello stesso: copiatelo da [Metriche dell'host](/docs/telemetry/host-otel-collector#metriche-dellhost). Lasciate fuori un altro mount sempre pieno, come un `.dmg` montato, con `exclude_mount_points`.
:::

:::details High Filesystem Usage mostra una sola serie su un host con più dischi
La query non ha un **Raggruppa per**. Ogni controllo legge allora solo il disco più pieno, e un solo incidente vale per tutti i dischi: la pagina **Metriche** del monitor traccia una sola linea con il nome della query, e la colonna **Osservato** in **Log di monitoraggio** conta punti dati invece di serie. Nella pagina **Criteri** del monitor, fate clic su **Modifica criteri**, aprite **Avanzato** in **Altri campi** e, nella query in **Seleziona metriche**, impostate **Raggruppa per** su `mountpoint` e `device`. Anche scegliere di nuovo il modello in **Su cosa avvisare** lo imposta, ma sostituisce i vostri criteri con quelli del modello. Al controllo successivo, ogni disco sopra la soglia apre il proprio incidente, e quello aperto per l'intero monitor si risolve se il suo criterio risolve automaticamente gli incidenti.
:::

## Passaggi successivi

:::cards
- [Host senza agent](/docs/telemetry/hosts-agentless): Monitorare host Linux, Windows, SNMP o BMC bare-metal da una sonda senza agent.
- [Collector OpenTelemetry sull'host](/docs/telemetry/host-otel-collector): Installare e configurare il collector che questo monitor legge.
- [Monitor server / VM](/docs/monitor/server-monitor): Il monitor per macchine a cui un agente invia i report.
- [Monitor metriche](/docs/monitor/metrics-monitor): Avvisare su qualsiasi metrica, tra host e servizi.
- [Panoramica degli incidenti](/docs/incidents/index): Cosa succede dopo che un criterio ha dichiarato un incidente.
:::
