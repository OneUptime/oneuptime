# Architettura

Un'installazione self-hosted di OneUptime è una manciata di container: un ingress da cui entra ogni richiesta, un'immagine dell'applicazione che fa il lavoro, le sonde che eseguono i controlli dei tuoi monitor e gli archivi di dati. Questa pagina mostra come si incastrano, che cosa fa ciascuno e quali connessioni attraversano la tua rete.

```mermaid title="Un'installazione self-hosted di OneUptime"
flowchart TB
    People["Persone<br/>e browser"]
    Senders["Mittenti di<br/>telemetria:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agenti"]
    Targets["Ciò che<br/>monitori:<br/>interno e<br/>pubblico"]
    subgraph Install["La tua rete"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["Applicazione<br/>dashboard,<br/>pagine di stato,<br/>API, ingestione,<br/>job in<br/>background"]
        Runner["Runner globale"]
        Probe["Sonde"]
        subgraph Data["Archivi di dati"]
            direction LR
            Postgres[("PostgreSQL<br/>configurazione,<br/>stato e code")]
            ClickHouse[("ClickHouse<br/>log, metriche,<br/>tracce")]
            Valkey[("Valkey<br/>(facoltativo)<br/>cache, contatori<br/>e lock")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"prendere<br/>i job,<br/>inviare i<br/>risultati"| App
    Probe -->|"prendere<br/>il lavoro,<br/>inviare i<br/>risultati"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Cosa mostra

- Le persone raggiungono OneUptime attraverso l'**ingress**, che termina TLS e instrada ogni richiesta all'applicazione: la Dashboard, le pagine di stato, l'API e ogni endpoint di ingestione a cui viene inviata la telemetria.
- L'**applicazione** conserva il proprio stato e le code dei suoi job in background in PostgreSQL, e la telemetria in ClickHouse. La sua cache, i suoi contatori e i suoi lock sono in Valkey (il fork con licenza BSD di Redis 7.2) dove ce n'è uno in funzione, che allora trasporta anche gli aggiornamenti in tempo reale. Il chart Helm ne esegue uno. Docker Compose lo fa solo se lo attivi, e altrimenti l'applicazione li tiene da sé.
- Le **sonde** possono girare dentro il tuo cluster (consigliato) e/o altrove nella tua rete. Possono monitorare:
  - Servizi interni/privati dietro il tuo firewall.
  - Risorse esterne/pubbliche su internet.
- I risultati delle sonde vengono inviati all'applicazione, accodati in PostgreSQL ed elaborati dai job in background nei tuoi archivi di dati. Una sonda che si trova altrove nella tua rete raggiunge l'applicazione attraverso l'ingress, al tuo URL di OneUptime.
- La telemetria (metriche, tracce, log e altro) viene acquisita dalla stessa applicazione e memorizzata in ClickHouse.

> [!NOTE]
> Se usi PostgreSQL, Valkey (o Redis) o ClickHouse esterni invece di quelli inclusi, l'applicazione si collega invece ai tuoi endpoint esterni. Il flusso logico resta lo stesso.

## I componenti

| Componente | Servizio Docker Compose | Chart Helm | Che cosa fa |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Termina TLS, serve il tuo nome host e i domini delle tue pagine di stato e instrada ogni richiesta all'applicazione. |
| Applicazione | `app` | `app` | La Dashboard, le pagine di stato, gli endpoint di API e di ingestione e, a meno che non li separi, i job in background. |
| Worker | Parte di `app` | `worker` (disattivato per impostazione predefinita) | I job in background, in pod propri, così che l'elaborazione pesante delle code non entri mai in competizione con le richieste API. |
| Critical worker | Parte di `app` | `criticalWorker` (attivo dal profilo di scala medium in su) | Gli avvisi e le escalation di reperibilità, i risultati delle sonde, le valutazioni dei monitor di telemetria e il lavoro che segue ogni nuovo incidente, in pod propri, così che un'ondata di telemetria non possa rallentarli. |
| Telemetry writer | Parte di `app` | `telemetryWriter` (disattivato per impostazione predefinita) | Un livello di dimensione fissa che esegue ogni inserimento in ClickHouse, così che gli inserimenti restino limitati per quanto scalino i worker. |
| Sonda | `probe-1` | `probes` | Esegue i controlli dei monitor e invia indietro i risultati. Ogni sonda inclusa è una sonda globale che tutti i progetti possono usare. |
| Browser runner | `browser-runner` | `browserRunner` di ciascuna delle `probes` | I browser in cui una sonda esegue i suoi monitor sintetici, accanto alla sonda. Solo quella sonda lo raggiunge. |
| Runner globale | `global-runner` | `globalRunner` | Un [Runner globale](/docs/runbooks/agents#runner-globali): esegue i passaggi JavaScript di ogni progetto che non sceglie un Runner proprio, ciascuno in una sandbox che raggiunge solo internet, e le correzioni del codice di OneUptime AI in ogni repository di codice che non ne sceglie nessuno. Ha una propria chiave e nient'altro del server. I passaggi Bash, SSH e kubectl vengono eseguiti sui [Runner](/docs/runbooks/agents) che installi dove devono essere eseguiti. |
| PostgreSQL | `postgres` | `postgresql`, oppure `postgresOperator.cnpg` | Progetti, monitor, incidenti, utenti e ogni altra impostazione e stato. Le code dei job in background. |
| ClickHouse | `clickhouse` | `clickhouse`, oppure `clickhouseOperator.altinity` | Log, metriche, tracce, eccezioni, profili e log dei monitor. |
| Valkey | `valkey` | `valkey`, disattivato per impostazione predefinita | La cache, i contatori, i lock e lo stato di breve durata, come le ricevute push in attesa, dove è in funzione. Più di una replica dell'applicazione ne ha bisogno. |
| ClamAV | `clamav` | `clamav` (disattivato per impostazione predefinita) | Analizza alla ricerca di malware i file che le persone inviano, prima che vengano salvati. Viene eseguito solo se lo attivi: `COMPOSE_PROFILES=clamav` con Docker Compose, `clamav.enabled` con Helm. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (disattivato per impostazione predefinita) | Effettua le chiamate telefoniche di OneUptime attraverso il tuo centralino SIP, con la voce generata sul server, per un'installazione che non può raggiungere un fornitore di telefonia (vedi [SMS e chiamate in rete isolata](/docs/self-hosted/air-gapped-sms-and-calls)). Viene eseguito solo se lo attivi: `COMPOSE_PROFILES=sip-voice-gateway` con Docker Compose, `sipVoiceGateway.enabled` con Helm. |

Tutti i ruoli dell'applicazione sono la stessa immagine: Docker Compose li esegue in un unico container `app`, e il chart Helm può eseguire il worker e il telemetry writer come deployment propri. Per dimensionare ogni livello, consulta [Dimensionamento e pianificazione della capacità](/docs/installation/sizing).

## I job in background

La maggior parte di ciò che OneUptime fa da sé viene eseguita come job in background, tramite code in PostgreSQL: gli avvisi e le escalation di reperibilità, i controlli di heartbeat, le notifiche agli iscritti, i risultati delle sonde, i flussi di lavoro, i runbook e gli avvisi che OneUptime invia ai suoi amministratori principali su se stesso.

Un server elabora le code a meno che non venga eseguito con `DISABLE_QUEUE_WORKERS=true`:

- **Docker Compose:** le elabora il container `app`. Con il profilo `worker` di `docker-compose.scale.yml`, imposta `DISABLE_QUEUE_WORKERS=true`, e le elaborano invece i container `worker`.
- **Kubernetes:** le elaborano i pod `app`. Con `worker.enabled`, il chart imposta `DISABLE_QUEUE_WORKERS=true` sui pod `app`, e le elaborano invece i pod `<release>-worker`.

`WORKER_QUEUES` indica le code da cui un server prende i job, così che i job che avvisano le persone vengano eseguiti separati dalla telemetria di massa. Dal profilo di scala medium in su, il chart esegue i pod `<release>-critical-worker`, che prendono da soli gli avvisi e le escalation di reperibilità, i risultati delle sonde, le valutazioni dei monitor di telemetria e il lavoro che segue ogni nuovo incidente (`WORKER_QUEUES=critical`), e i pod `app` e `worker` lasciano loro quelle code (`WORKER_QUEUES=-critical`): così un'ondata di telemetria non può rallentare gli avvisi. Su Docker Compose, il profilo `critical-worker` di `docker-compose.scale.yml` fa lo stesso.

Nell'Enterprise Edition, **Admin Dashboard > Integrità di OneUptime > Code in background** mostra quanti worker prendono i job di ogni coda, e la release che ciascuno esegue.

### Quando nessun server elabora le code

Quando nessun server prende i job da una coda, i suoi job attendono e nessuno viene eseguito, eppure la coda sembra tranquilla: di ogni job pianificato vi attende una sola esecuzione, la prossima, quindi quasi niente risulta in attesa. La parte alta di **Integrità di OneUptime**, `npm run doctor` e `HelmChart/Public/diagnose.sh` nominano queste code, come qualcosa da sistemare quando tra di esse ci sono gli avvisi di reperibilità o le notifiche. Dicono anche quando i job pianificati di una coda sono in ritardo di più di cinque minuti nonostante un worker sia connesso, e quando i controlli di OneUptime stesso, che inviano agli amministratori principali i loro avvisi e le email sulla capacità, non vengono eseguiti da 15 minuti.

Per far elaborare di nuovo le code a un server:

- **Docker Compose:** imposta `DISABLE_QUEUE_WORKERS=false` in `config.env`, così che le elabori il container `app`. Oppure mantieni i container `worker`: metti `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` e `COMPOSE_PROFILES=worker` in `config.env`, così che `npm start` e `npm run update` li mantengano. Poi esegui `npm start`. Se i container `worker` sono in esecuzione, leggi il loro log con `npm run logs -- worker`.
- **Kubernetes:** guarda perché i pod dei worker non prendono job:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  I pod che continuano a riavviarsi spesso hanno poca memoria: aumenta `worker.resources`, poi esegui `helm upgrade`.

Quando le code sono quelle che `WORKER_QUEUES=-critical` lascia ai critical worker (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` e `RecordCreatedFollowUp`), la soluzione nomina invece i critical worker. Su Docker Compose, controlla che `COMPOSE_PROFILES` nomini `critical-worker`, esegui `npm start` e leggi il loro log con `npm run logs -- critical-worker`: i job di quelle code dicono lì perché falliscono. Su Kubernetes, guarda allo stesso modo perché i pod `<release>-critical-worker` non prendono job, e nel loro log perché i job di quelle code falliscono; aumenta `criticalWorker.resources` per i pod che continuano a riavviarsi. Quando i critical worker restano indietro, Integrità di OneUptime nomina `CRITICAL_WORKER_REPLICAS` su Docker Compose, e `criticalWorker.keda.maxReplicas` o `criticalWorker.replicaCount` su Kubernetes.

OneUptime conta i worker in PostgreSQL, dove ognuno segnala ogni 30 secondi che prende i job di una coda. Quando non è possibile leggerlo, OneUptime lo dice invece di dichiarare sane le code: la parte alta di **Integrità di OneUptime**, `npm run doctor` e `HelmChart/Public/diagnose.sh` nominano **Worker delle code** come un controllo che non è stato possibile eseguire, e la pagina Code in background mostra i loro worker come sconosciuti.

### Quando un job pianificato si ferma o continua a fallire

OneUptime esegue circa 240 job pianificati su queste code: escalation di reperibilità, controlli di heartbeat, conservazione dei dati, rinnovo dei certificati e, nell'Enterprise Edition, backup. Ogni esecuzione registra in PostgreSQL quando è iniziata, quanto è durata e come è finita, che tu invii o meno da qualche parte la telemetria di OneUptime stesso. **Admin Dashboard > Integrità di OneUptime > Job pianificati** elenca ogni job, in ogni edizione, con la sua pianificazione, la sua ultima esecuzione, come è finita e quante esecuzioni di fila sono fallite.

La parte alta di **Integrità di OneUptime**, `npm run doctor` e `HelmChart/Public/diagnose.sh` nominano:

- un job che non è partito per tre dei suoi intervalli: la sua prossima esecuzione potrebbe non essere stata accodata. Un job su una coda che nessun server elabora è lasciato al problema di quella coda, sopra.
- un job le cui ultime tre esecuzioni sono fallite o hanno superato il tempo, con il suo ultimo errore. Un'esecuzione che fallisce non viene ripetuta: il nuovo tentativo è la successiva esecuzione pianificata del job.
- un job le cui ultime tre esecuzioni sono state saltate perché la sua esecuzione precedente era ancora in corso: un'esecuzione dura più di quanto la pianificazione del job consenta, quindi il job viene eseguito meno spesso di quanto dica la sua pianificazione.

Un job che non è partito, o che continua a fallire, è qualcosa da sistemare quando è un job di reperibilità, di escalation o di heartbeat, e altrimenti merita un'occhiata. Un job che viene saltato merita un'occhiata. Di un job che il suo dispatcher esegue solo quando c'è lavoro, come un job di notifica ai proprietari, non si dice mai che non viene eseguito: lo si dice del suo dispatcher. In una nuova installazione, un job senza esecuzioni registrate non viene nominato finché non sono passati tre dei suoi intervalli.

Un job che si è fermato riparte quando la sua prossima esecuzione viene accodata: ogni server che elabora le code accoda all'avvio la prossima esecuzione di ogni job, e riaccoda un'esecuzione sparita entro pochi secondi dalla sua ora. Registra come errore ogni esecuzione che non è riuscito ad accodare, con `Could not queue the run of`. Per vedere perché un job fallisce, cerca il nome del job nel log di quei server:

- **Docker Compose:** `npm run logs -- app`, oppure `npm run logs -- worker` quando le code le elaborano i container `worker`.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, oppure `kubectl logs deploy/<release>-worker` quando è impostato `worker.enabled`.

### Quando i job in background continuano a fallire

Ogni job in background che fallisce definitivamente, dopo il suo ultimo tentativo, viene conservato in PostgreSQL in base alla sua coda, con i suoi dati, il suo ultimo errore e le ultime righe che ha registrato, entrambi senza i segreti. Una coda conserva i suoi ultimi 100 job falliti, `MonitorIngest` e `TelemetryMonitorEvaluation` i loro ultimi 50, e il log di audit di più, come descritto più sotto. Un'esecuzione che si ferma al suo limite di tempo e ritorna entro il suo margine non è un errore.

**Admin Dashboard > Integrità di OneUptime > Code in background** elenca, in ogni edizione, i job in background che sono falliti nell'ultima ora: quante volte ciascuno è fallito negli ultimi 15 minuti e nell'ora, quando è fallito la prima e l'ultima volta, e perché è fallito l'ultima volta. Contano solo i job falliti che la coda conserva. Quando 10 o più job di una coda sono falliti negli ultimi 15 minuti, la parte alta di **Integrità di OneUptime**, `npm run doctor` e `HelmChart/Public/diagnose.sh` nominano quella coda, il job fallito per ultimo e il suo errore, come qualcosa che merita un'occhiata. Nell'Enterprise Edition, **Admin Dashboard > Integrità di OneUptime > Code in background** mostra quella coda come in errore, e una coda con meno errori nell'ultima ora con quanti sono. I job falliti che una coda conserva, per quanto vecchi, non la rendono più rossa.

Per vedere perché i job falliscono, leggi l'errore che l'elenco mostra, poi il log dei server che elaborano le code, con i comandi qui sopra: ogni errore viene registrato come `Queue job failed`, con il nome del job. Correggi ciò che l'errore indica, spesso un server di posta, un webhook o un altro servizio che rifiuta OneUptime. Quando i job smettono di fallire, i conteggi scendono man mano che passa l'ora.

Una volta sistemato, esegui di nuovo i job falliti. Ogni job dell'elenco ha **Riprova**, che esegue ancora una volta ognuno dei suoi job falliti, e **Scarta**, che li rimuove con i loro dati dopo la tua conferma. Entrambi agiscono su ogni suo job fallito che la coda conserva, per quanto vecchio. Nell'Enterprise Edition, **Vedi errori** accanto a una coda in **Code in background** mostra i suoi job falliti, con **Riprova tutti** e **Scarta tutti**. Solo un amministratore principale può usarli, e **Admin Dashboard > Integrità di OneUptime > Log di integrità** registra ogni uso: chi, quale coda e quale job, e quanti job. Per questo non ti serve più la dashboard delle code (`ENABLE_QUEUE_DASHBOARD`).

### Quando non è stato possibile salvare le voci del log di audit

Un worker salva ogni voce del log di audit in ClickHouse. Quando ClickHouse rifiuta l'inserimento, il job che contiene la voce viene ritentato per circa un giorno. Un job che fallisce ancora viene conservato con i job falliti del log di audit, gli ultimi 10.000, per quanto vecchi: riavvii, deploy e nuovi worker non li rimuovono più. Le sue voci non sono salvate da nessun'altra parte.

Finché il log di audit ne conserva qualcuno, la parte alta di **Integrità di OneUptime** e `npm run doctor` lo dicono, con almeno quante voci: ogni job contiene una o più voci. Quando ClickHouse accetta di nuovo gli inserimenti, ad esempio quando il suo disco ha spazio, scegli **Riprova** sotto quel problema nella prima pagina di **Integrità di OneUptime**. Ogni job viene eseguito ancora una volta, e le sue voci compaiono nel log di audit quando un worker le salva, con l'ora in cui vengono salvate. Nell'Enterprise Edition fa lo stesso **Riprova tutti** negli errori della coda `AuditLogWrite` in **Code in background**. **Scarta** rimuove le voci definitivamente. Solo un amministratore principale può fare l'una o l'altra cosa, e **Admin Dashboard > Integrità di OneUptime > Log di integrità** registra ogni uso.

### Quando un processo continua a riavviarsi

Ogni processo server di OneUptime (l'applicazione, e il worker, l'ingest e il telemetry writer dove vengono eseguiti separatamente) riferisce a Valkey ogni 10 secondi: la sua versione, la sua memoria e per quanto tempo il suo event loop è rimasto bloccato. **Admin Dashboard > Integrità di OneUptime > Processi** li elenca, in ogni edizione, con il modo in cui è finita ogni esecuzione delle ultime 24 ore: fermata, terminata senza uno spegnimento pulito, andata in crash, o non avviata, con la prima riga del suo errore. Un avvio fallito resta elencato per un giorno, così puoi ancora leggerne il motivo dopo averlo sistemato.

La parte alta di **Integrità di OneUptime**, `npm run doctor` e `HelmChart/Public/diagnose.sh` dicono quando:

- un container o un pod si è riavviato 3 o più volte in un'ora dopo esecuzioni terminate senza uno spegnimento pulito, andate in crash o non avviate. Da 10 volte, è qualcosa da sistemare. Un aggiornamento progressivo, uno scale-out e `docker compose restart` non vengono contati: fermano ogni processo in modo pulito, o avviano nuovi pod;
- un processo ha usato più del 90% del limite di memoria del suo container in ciascuno dei suoi ultimi tre rapporti oppure, se è di una versione precedente, che esegue Node.js, più del 90% del suo heap;
- l'event loop di un processo è rimasto bloccato per un secondo o più in ciascuno dei suoi ultimi tre rapporti;
- nessun processo di un ruolo ha riferito da un po', e gli ultimi non si sono fermati in modo pulito.

Un'esecuzione terminata senza uno spegnimento pulito è stata uccisa: il più delle volte per esaurimento della memoria, a volte per un controllo di integrità fallito o un nodo perso. Quando nell'ultimo rapporto usava il 90% o più della sua memoria, OneUptime dice che probabilmente l'ha esaurita. Per dare più memoria a un processo:

- **Docker Compose:** I container di OneUptime non hanno limiti di memoria, quindi dai più memoria al server. Su un server piccolo, attiva invece il profilo a bassa RAM: imposta `ONEUPTIME_COMPOSE_OVERLAY=low-ram` e `SERVER_PRODUCTS=monitoring-and-status-pages` in `config.env`, poi esegui `npm start`. Con quel profilo ogni container ha un limite di memoria: per aumentare quello dell'app, imposta `mem_limit` sotto `app` in `docker-compose.override.yml`, poi esegui `npm start`. Leggi che cosa ha registrato un container prima di fermarsi con `docker compose logs app`.
- **Kubernetes:** aumenta `app.resources.limits.memory` nei tuoi valori (lo stesso sotto `worker`, `telemetryWriter` o `ingest` per quei pod), poi esegui `helm upgrade`. Leggi che cosa ha registrato un pod prima del suo ultimo riavvio con `kubectl logs --previous <pod>`.

Con Valkey fermo, la pagina non può elencare i processi, e Integrità di OneUptime li elenca tra i controlli che non è riuscita a eseguire.

### Quando parti di OneUptime eseguono release o impostazioni diverse

Dopo un aggiornamento, una parte di OneUptime che non l'ha seguito continua a eseguire la vecchia release: un nuovo pod che non riesce a scaricare la sua immagine lascia in servizio quello vecchio, un worker fissato a un tag più vecchio, un container che non è stato ricreato, una sonda globale o un Runner che hai avviato tu. **Admin Dashboard > Integrità di OneUptime > Versioni** elenca, in ogni edizione, la release, la build e l'edizione di questo server, ogni processo server, ogni sonda globale e le sue repliche, ogni Runner globale, e la versione che riportano PostgreSQL, ClickHouse e Valkey. Una parte su una release diversa da quella del server viene segnalata, con il modo per aggiornarla.

**Admin Dashboard > Integrità di OneUptime > Sonde globali** elenca insieme le sonde globali e i Runner globali, in ogni edizione: se ciascuno è connesso, la sua release rispetto a quella del server, e quando è stato visto l'ultima volta. La riga di una sonda globale dice anche quando è indietro, quante delle sue repliche riferiscono, quante di queste sono in difficoltà, quanto sono occupate, quanti risultati hanno scartato, e l'autoscaler che le esegue. I problemi di Integrità di OneUptime che nominano una sonda o un Runner sono sulla sua riga, e ciascuno apre la panoramica, dove si trova la sua soluzione. Finché Runbook e Codice sono entrambi disattivati, nessun lavoro viene eseguito su un Runner, quindi non ne viene elencato nessuno.

**Admin Dashboard > Integrità di OneUptime > Sonde globali** elenca, in ogni edizione, in **Repliche delle sonde**, ogni replica di ogni sonda connessa che ha riferito negli ultimi 5 minuti, con ciò che ha riferito: la sua release, quando ha riferito l'ultima volta, che cosa non va e da quando è in esecuzione, quanti controlli, controlli browser sintetici e interrogazioni di dispositivi di rete esegue contemporaneamente su quanti può eseguirne, i risultati in attesa di invio e quelli che ha scartato da quando è partita, il suo blocco più lungo, la sua memoria, e se può eseguire ping e un browser. Il numero di cui parla un problema di Integrità di OneUptime è evidenziato: in rosso dove sono andati persi risultati o controlli, in ambra altrimenti. Integrità di OneUptime legge prima le repliche di ogni sonda globale connessa, poi quelle delle sonde personalizzate che hanno riferito per ultime, fino a 200 sonde in tutto, così i problemi di una sonda globale non vengono mai tralasciati dove sono connesse molte sonde personalizzate.

Ogni processo server riferisce anche ciò che legge delle proprie impostazioni. La parte alta di **Integrità di OneUptime**, `npm run doctor` e `HelmChart/Public/diagnose.sh` dicono quando:

- dei processi server hanno eseguito versioni diverse fianco a fianco per più di 10 minuti, nominando i ruoli e gli host su ciascuna versione. Un aggiornamento progressivo sostituisce i suoi pod in pochi minuti e non viene segnalato;
- un'impostazione che ogni processo deve condividere differisce tra loro per più di 10 minuti: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` e `HTTP_PROTOCOL`, e `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` tra i processi app, ingest e worker. Il problema nomina l'impostazione e i processi da ciascuna parte, mai un valore. Ogni processo confronta un'impronta con chiave, mai il valore o un suo semplice hash, e le impronte non lasciano mai il server;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, o un `ENCRYPTION_SECRET` di serie, è impostato in alcuni processi e non in altri, nominandoli, qualunque processo risponda;
- un'impostazione ha un valore non valido in un processo, nominando i ruoli che usano invece il suo valore predefinito, come `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- una sonda globale connessa esegue una release distante una versione minor o più da quella del server, dopo che la release del server è in esecuzione da 10 minuti, oppure le sue repliche hanno eseguito release diverse fianco a fianco per 10 minuti. Le build di pre-release e di test del server non vengono confrontate.

Per portare ogni parte alla stessa release e alle stesse impostazioni:

- **Docker Compose:** imposta ogni impostazione una sola volta in `config.env`, toglila da ogni `docker-compose.override.yml` che la imposta per un solo servizio, ed esegui `npm start`. Ricrea ogni container sulla release che `config.env` indica (`APP_TAG`). `npm run update` aggiorna anche le sonde e il Runner che Docker Compose esegue.
- **Kubernetes:** imposta ogni impostazione una sola volta per ogni componente nei tuoi valori, non nell'`extraEnv` di un solo componente, ed esegui `helm upgrade`. Quando i nuovi pod non sostituiscono i vecchi, `kubectl rollout status deployment/<name>` e `kubectl describe pod <pod>` mostrano perché. I pod che hanno mantenuto un vecchio valore di un Secret che hai cambiato prendono quello nuovo quando si riavviano: `kubectl rollout restart deployment/<name>`.
- **Una sonda o un Runner che hai avviato tu:** scarica `oneuptime/probe:<release>` o `oneuptime/runner:<release>` per la release del server, e avvialo di nuovo.

## Connessioni in uscita dalla tua rete

Si stabiliscono cinque connessioni, a meno che tu non cambi un'impostazione:

- Una volta al giorno, l'applicazione chiede all'API di GitHub (`api.github.com`) se è uscita una versione più recente. Legge anche gli avvisi di sicurezza pubblicati da OneUptime, così i tuoi amministratori principali vengono informati quando uno di essi riguarda la versione che esegui ([Controlli di aggiornamento e sicurezza](/docs/self-hosted/update-checks)). Per disattivarlo, imposta `updateCheck.disabled: true` nel chart Helm, oppure `DISABLE_UPDATE_CHECK=true` in `config.env` con Docker Compose.
- Una volta al giorno, l'applicazione comunica a `oneuptime.com` l'indirizzo della tua installazione e la versione che esegue, così OneUptime sa quali installazioni eseguono ancora una versione con un problema di sicurezza. Non viene inviato nulla sui tuoi utenti, progetti o dati di monitoraggio. Per disattivarlo, imposta `instanceCheckIn.disabled: true` nel chart Helm, oppure `DISABLE_INSTANCE_CHECK_IN=true` in `config.env` con Docker Compose.
- Registrarsi con «Avvisami delle patch di sicurezza e delle nuove versioni» selezionato, come lo è all'inizio, invia a `oneuptime.com` il nome e l'email della persona, l'azienda e il numero di telefono indicati, e l'indirizzo e la versione della tua installazione. Deselezionalo su una rete senza accesso a internet. Con la chiamata giornaliera qui sopra disattivata, il modulo non la propone più e non viene inviato nulla.
- Su Kubernetes, le sonde ricorrono ai resolver pubblici `8.8.8.8` e `1.1.1.1` dopo il DNS del tuo cluster. Imposta `dnsConfig.nameservers` su `[]` per tenere ogni risoluzione sul tuo DNS.
- Ogni sonda chiede a google.com, facebook.com, microsoft.com, youtube.com e apple.com se raggiunge ancora internet: all'avvio, ogni dieci minuti e dopo un controllo fallito di un indirizzo pubblico ([Quando una sonda perde l'accesso a internet](/docs/probe/custom-probe#quando-una-sonda-perde-laccesso-a-internet)). Per disattivarlo, imposta `probes.<name>.internetAccessCheckEnabled: false` nel chart Helm, oppure `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` in `config.env` con Docker Compose.

Tutto il resto si collega all'esterno solo quando lo attivi, e ognuno ha una pagina che indica gli indirizzi esatti da consentire:

| Connessione in uscita | Usata per | Dove approfondire |
| --- | --- | --- |
| Email (SMTP, oppure l'API di SendGrid) | Notifiche e inviti | [SMTP](/docs/emails/smtp) |
| Twilio | SMS e chiamate telefoniche | [Integrazione Twilio](/docs/self-hosted/twilio-integration) |
| Il relay push di OneUptime, Expo o il server push di un telefono senza Google | Notifiche push mobili | [Notifiche push](/docs/self-hosted/push-notifications) |
| Slack e Microsoft Teams | Notifiche e azioni nello spazio di lavoro | [Integrazione Slack](/docs/self-hosted/slack-integration) |
| Un provider di LLM, come OpenAI, Anthropic, Microsoft Foundry o un modello che esegui tu stesso | OneUptime AI | [Provider di LLM](/docs/ai/llm-provider) |
| `oneuptime.com` | Attivare online una licenza Enterprise | [Edizione Enterprise](/docs/self-hosted/enterprise) |
| Let's Encrypt | I certificati che OneUptime ordina da sé: per l'indirizzo della tua installazione con `PROVISION_SSL=true` (`ssl.provision` nel chart Helm) e per i domini propri delle pagine di stato | [Certificati delle pagine di stato](/docs/status-pages/branding-and-domains#certificati-ssl) |
| L'emittente di un certificato, all'indirizzo che il certificato indica | Chiedere se ha revocato il certificato di un indirizzo `https` che uno dei tuoi monitor controlla | [Monitor certificato SSL](/docs/monitor/ssl-certificate-monitor) |
| Aggiornamenti delle firme di ClamAV, da `database.clamav.net` | La scansione antimalware dei file inviati, quando attivi il ClamAV incluso in OneUptime | [Scansione antimalware](/docs/forms/sharing-and-security#scansione-antimalware) |
| L'URL di heartbeat che imposti, come quello di un monitor di richieste in arrivo su OneUptime Cloud | Far sapere a qualcuno fuori da OneUptime quando OneUptime, i suoi database o i suoi worker si fermano | [Sorvegliare OneUptime dall'esterno](/docs/installation/docker-compose#sorvegliare-oneuptime-dallesterno) |

Le connessioni nell'altra direzione – SendGrid che consegna le email in arrivo, Slack e Microsoft Teams che richiamano – richiedono che l'ingress sia raggiungibile da internet. Quali indirizzi privati possano raggiungere l'applicazione e le sonde lo decidi tu: vedi [Accesso alla rete privata](/docs/self-hosted/private-network-access).

Il logo di OneUptime viaggia dentro ogni email che OneUptime invia, quindi si vede anche su una rete senza accesso a internet, e aprire un'email non chiede nulla a nessun altro host. Anche un logo che carichi tu viaggia dentro l'email: il tuo logo quando è un PNG, un JPEG o una GIF, e il logo di una pagina di stato quando è un PNG, un JPEG, una GIF, un WebP o un SVG, che OneUptime trasforma in un'immagine delle dimensioni dell'intestazione dell'email. Ogni altra immagine che carichi viene mostrata dal tuo URL di OneUptime, che chi legge quelle email deve poter raggiungere, e così anche il logo SVG di una pagina di stato le cui parole sono testo e non forme.

## Passaggi successivi

:::cards
- [Docker Compose](/docs/installation/docker-compose): Installa tutti i componenti su una sola macchina.
- [Dimensionamento e pianificazione della capacità](/docs/installation/sizing): Quanta CPU, memoria e disco serve a ogni livello.
- [Sonde personalizzate](/docs/probe/custom-probe): Esegui una sonda dentro un'altra rete.
- [Edizione Enterprise](/docs/self-hosted/enterprise): Che cosa aggiungono le immagini Enterprise e come funzionano le licenze.
:::
