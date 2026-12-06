# Architettura

Un'installazione self-hosted di OneUptime è una manciata di container: un ingress da cui entra ogni richiesta, un'immagine dell'applicazione che fa il lavoro, le sonde che eseguono i controlli dei tuoi monitor e tre archivi di dati. Questa pagina mostra come si incastrano, che cosa fa ciascuno e quali connessioni attraversano la tua rete.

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
            Postgres[("PostgreSQL<br/>configurazione<br/>e stato")]
            ClickHouse[("ClickHouse<br/>log, metriche,<br/>tracce")]
            Valkey[("Valkey<br/>cache e<br/>code")]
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
- L'**applicazione** legge e scrive il proprio stato in PostgreSQL, conserva la telemetria in ClickHouse e usa Valkey (il fork con licenza BSD di Redis 7.2) come cache e per le code su cui lavorano i suoi job in background.
- Le **sonde** possono girare dentro il tuo cluster (consigliato) e/o altrove nella tua rete. Possono monitorare:
  - Servizi interni/privati dietro il tuo firewall.
  - Risorse esterne/pubbliche su internet.
- I risultati delle sonde vengono inviati all'applicazione, accodati in Valkey ed elaborati dai job in background nei tuoi archivi di dati. Una sonda che si trova altrove nella tua rete raggiunge l'applicazione attraverso l'ingress, al tuo URL di OneUptime.
- La telemetria (metriche, tracce, log e altro) viene acquisita dalla stessa applicazione e memorizzata in ClickHouse.

> [!NOTE]
> Se usi PostgreSQL, Valkey (o Redis) o ClickHouse esterni invece di quelli inclusi, l'applicazione si collega invece ai tuoi endpoint esterni. Il flusso logico resta lo stesso.

## I componenti

| Componente | Servizio Docker Compose | Chart Helm | Che cosa fa |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Termina TLS, serve il tuo nome host e i domini delle tue pagine di stato e instrada ogni richiesta all'applicazione. |
| Applicazione | `app` | `app` | La Dashboard, le pagine di stato, gli endpoint di API e di ingestione e, a meno che non li separi, i job in background. |
| Worker | Parte di `app` | `worker` (disattivato per impostazione predefinita) | I job in background, in pod propri, così che l'elaborazione pesante delle code non entri mai in competizione con le richieste API. |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | Parte di `app` | `telemetryWriter` (disattivato per impostazione predefinita) | Un livello di dimensione fissa che esegue ogni inserimento in ClickHouse, così che gli inserimenti restino limitati per quanto scalino i worker. |
| Sonda | `probe-1` | `probes` | Esegue i controlli dei monitor e invia indietro i risultati. Ogni sonda inclusa è una sonda globale che tutti i progetti possono usare. |
| Runner globale | `global-runner` | `globalRunner` | Un [Runner globale](/docs/runbooks/agents#runner-globali): esegue i passaggi JavaScript di ogni progetto che non sceglie un Runner proprio, ciascuno in una sandbox che raggiunge solo internet, e le correzioni del codice di OneUptime AI in ogni repository di codice che non ne sceglie nessuno. Ha una propria chiave e nient'altro del server. I passaggi Bash, SSH e kubectl vengono eseguiti sui [Runner](/docs/runbooks/agents) che installi dove devono essere eseguiti. |
| PostgreSQL | `postgres` | `postgresql`, oppure `postgresOperator.cnpg` | Progetti, monitor, incidenti, utenti e ogni altra impostazione e stato. |
| ClickHouse | `clickhouse` | `clickhouse`, oppure `clickhouseOperator.altinity` | Log, metriche, tracce, eccezioni, profili e log dei monitor. |
| Valkey | `valkey` | `valkey` | La cache, le code dei job e lo stato di breve durata, come le ricevute push in attesa. |
| ClamAV | `clamav` | `clamav` (disattivato per impostazione predefinita) | Analizza alla ricerca di malware i file che le persone inviano, prima che vengano salvati. Viene eseguito solo se lo attivi: `COMPOSE_PROFILES=clamav` con Docker Compose, `clamav.enabled` con Helm. |

Tutti i ruoli dell'applicazione sono la stessa immagine: Docker Compose li esegue in un unico container `app`, e il chart Helm può eseguire il worker e il telemetry writer come deployment propri. Per dimensionare ogni livello, consulta [Dimensionamento e pianificazione della capacità](/docs/installation/sizing).

## Connessioni in uscita dalla tua rete

Si stabiliscono quattro connessioni, a meno che tu non cambi un'impostazione:

- Una volta al giorno, l'applicazione chiede all'API di GitHub (`api.github.com`) se è uscita una versione più recente. Legge anche gli avvisi di sicurezza pubblicati da OneUptime, così i tuoi amministratori principali vengono informati quando uno di essi riguarda la versione che esegui ([Controlli di aggiornamento e sicurezza](/docs/self-hosted/update-checks)). Per disattivarlo, imposta `updateCheck.disabled: true` nel chart Helm, oppure `DISABLE_UPDATE_CHECK=true` in `config.env` con Docker Compose.
- Una volta al giorno, l'applicazione comunica a `oneuptime.com` l'indirizzo della tua installazione e la versione che esegue, così OneUptime sa quali installazioni eseguono ancora una versione con un problema di sicurezza. Non viene inviato nulla sui tuoi utenti, progetti o dati di monitoraggio. Per disattivarlo, imposta `instanceCheckIn.disabled: true` nel chart Helm, oppure `DISABLE_INSTANCE_CHECK_IN=true` in `config.env` con Docker Compose.
- Registrarsi con «Avvisami delle patch di sicurezza e delle nuove versioni» selezionato, come lo è all'inizio, invia a `oneuptime.com` il nome e l'email della persona, l'azienda e il numero di telefono indicati, e l'indirizzo e la versione della tua installazione. Deselezionalo su una rete senza accesso a internet. Con la chiamata giornaliera qui sopra disattivata, il modulo non la propone più e non viene inviato nulla.
- Su Kubernetes, le sonde ricorrono ai resolver pubblici `8.8.8.8` e `1.1.1.1` dopo il DNS del tuo cluster. Imposta `dnsConfig.nameservers` su `[]` per tenere ogni risoluzione sul tuo DNS.

Tutto il resto si collega all'esterno solo quando lo attivi, e ognuno ha una pagina che indica gli indirizzi esatti da consentire:

| Connessione in uscita | Usata per | Dove approfondire |
| --- | --- | --- |
| Email (SMTP, oppure l'API di SendGrid) | Notifiche e inviti | [SMTP](/docs/emails/smtp) |
| Twilio | SMS e chiamate telefoniche | [Integrazione Twilio](/docs/self-hosted/twilio-integration) |
| Il relay push di OneUptime, oppure Expo | Notifiche push mobili | [Notifiche push](/docs/self-hosted/push-notifications) |
| Slack e Microsoft Teams | Notifiche e azioni nello spazio di lavoro | [Integrazione Slack](/docs/self-hosted/slack-integration) |
| Un provider di LLM, come OpenAI, Anthropic, Microsoft Foundry o un modello che esegui tu stesso | OneUptime AI | [Provider di LLM](/docs/ai/llm-provider) |
| `oneuptime.com` | Attivare online una licenza Enterprise | [Edizione Enterprise](/docs/self-hosted/enterprise) |
| Let's Encrypt | I certificati che OneUptime ordina da sé: per l'indirizzo della tua installazione con `PROVISION_SSL=true` (`ssl.provision` nel chart Helm) e per i domini propri delle pagine di stato | [Certificati delle pagine di stato](/docs/status-pages/branding-and-domains#certificati-ssl) |
| Aggiornamenti delle firme di ClamAV, da `database.clamav.net` | La scansione antimalware dei file inviati, quando attivi il ClamAV incluso in OneUptime | [Scansione antimalware](/docs/forms/sharing-and-security#scansione-antimalware) |

Le connessioni nell'altra direzione – SendGrid che consegna le email in arrivo, Slack e Microsoft Teams che richiamano – richiedono che l'ingress sia raggiungibile da internet. Quali indirizzi privati possano raggiungere l'applicazione e le sonde lo decidi tu: vedi [Accesso alla rete privata](/docs/self-hosted/private-network-access).

Il logo di OneUptime viaggia dentro ogni email che OneUptime invia, quindi si vede anche su una rete senza accesso a internet, e aprire un'email non chiede nulla a nessun altro host. Anche un logo che carichi tu viaggia dentro l'email: il tuo logo quando è un PNG, un JPEG o una GIF, e il logo di una pagina di stato quando è un PNG, un JPEG, una GIF, un WebP o un SVG, che OneUptime trasforma in un'immagine delle dimensioni dell'intestazione dell'email. Ogni altra immagine che carichi viene mostrata dal tuo URL di OneUptime, che chi legge quelle email deve poter raggiungere, e così anche il logo SVG di una pagina di stato le cui parole sono testo e non forme.

### When no server works the queues

When no server takes jobs from a queue, its jobs wait and none runs, yet the queue looks calm: a scheduled job stays in the queue's delayed set until a worker asks for it, so nothing counts as waiting. The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name such queues, as something to fix when on-call paging or notifications are among them. They also say when a queue's scheduled jobs are more than five minutes late though a worker is connected, and when OneUptime's own checks, which send master admins their alerts and capacity emails, have not run for 15 minutes.

To have a server work the queues again:

- **Docker Compose:** set `DISABLE_QUEUE_WORKERS=false` in `config.env`, so the `app` container works them. Or keep the `worker` containers: put `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` and `COMPOSE_PROFILES=worker` in `config.env`, so `npm start` and `npm run update` keep them. Then run `npm start`. If the `worker` containers run, read their log with `npm run logs --services=worker`.
- **Kubernetes:** see why the worker pods take no jobs:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Pods that keep restarting are often short of memory: raise `worker.resources`, then run `helm upgrade`.

When the queues are the ones `WORKER_QUEUES=-critical` leaves to the critical workers (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` and `RecordCreatedFollowUp`), the fix names the critical workers instead. On Docker Compose, check that `COMPOSE_PROFILES` names `critical-worker`, run `npm start`, and read their log with `npm run logs --services=critical-worker`: the jobs of those queues say there why they fail. On Kubernetes, see why the `<release>-critical-worker` pods take no jobs the same way, and in their log why the jobs of those queues fail; raise `criticalWorker.resources` for pods that keep restarting. When the critical workers fall behind, OneUptime Health names `CRITICAL_WORKER_REPLICAS` on Docker Compose, and `criticalWorker.keda.maxReplicas` or `criticalWorker.replicaCount` on Kubernetes.

Some managed Valkey and Redis services do not answer `CLIENT LIST`. There OneUptime cannot count the workers, and says so rather than call the queues healthy: the top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name **Queue workers** as a check that could not run, and the Background Queues page shows their workers as unknown. A queue whose scheduled jobs are late is still named.

### When a scheduled job stops or keeps failing

OneUptime runs some 280 scheduled jobs on these queues: on-call escalations, heartbeat checks, retention, certificate renewal and, on the Enterprise Edition, backups. Each run records in Valkey when it started, how long it took and how it ended, whether or not you send OneUptime's own telemetry anywhere. **Admin Dashboard > OneUptime Health > Scheduled Jobs** lists every job, on every edition, with its schedule, its last run, how that ended, and how many runs in a row failed.

The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name:

- a job that has not started for three of its intervals: its schedule may be gone from Valkey. A job on a queue no server works is left to that queue's finding, above.
- a job whose last three runs failed or ran out of time, with its last error. A run that fails is not run again: the job's next scheduled run is the retry.
- a job whose last three runs were skipped because its previous run was still going: a run takes longer than the job's schedule allows, so the job runs less often than its schedule says.

A job that has not started, or keeps failing, is something to fix when it is an on-call, escalation or heartbeat job, and worth a look otherwise. A job that is skipped is worth a look. A job its dispatcher runs only when it has work, such as an owner notification job, is never said not to run: its dispatcher is. On a new install, or after a Valkey restart that lost its data, a job with no run recorded is not named until three of its intervals have passed.

A job that stopped runs again once its schedule is back: each server that works the queues puts its schedules back as it starts, when its connection to Valkey comes back, and within two minutes of Valkey losing one while it runs, to a `FLUSHALL`, to eviction when its `maxmemory-policy` is not `noeviction`, or to a removal in the queue dashboard. It logs each schedule it puts back as an error, with `was missing from Valkey and was added again`. To see why a job fails, read the log of those servers for the job's name:

- **Docker Compose:** `npm run logs --services=app`, or `npm run logs --services=worker` when the `worker` containers work the queues.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, or `kubectl logs deploy/<release>-worker` when `worker.enabled` is set.

### When background jobs keep failing

Each background job that fails for good, after its last try, is counted in Valkey by its queue and its name, with the first line of its last error, secrets taken out. A job that removes itself when done, such as a follow-up of a monitor's status change, leaves no failed job behind, and is counted too. A job's data is never kept. A run that stops at its time limit and returns within its grace is not a failure.

The first page of **OneUptime Health** lists, on every edition, the background jobs that failed in the last hour: how many times each failed in the last 15 minutes and in the hour, when it first and last failed, and why it last failed. When 10 or more jobs of one queue failed in the last 15 minutes, the top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name that queue, the job that failed last and its error, as worth a look. On the Enterprise Edition, **Admin Dashboard > OneUptime Health > Background Queues** shows that queue as failing, and a queue with fewer failures in the last hour with how many. The failed jobs a queue keeps, however old, no longer make it red.

To see why the jobs fail, read the error the list shows, then the log of the servers that work the queues, with the commands above: each failure is logged as `Queue job failed`, with the job's name. Fix what the error names, often a mail server, a webhook or another service that refuses OneUptime. Once the jobs stop failing, the counts fall as the hour passes.

Once you have fixed it, run the failed jobs again. A job in the list whose queue keeps its failed jobs has **Retry**, which runs each failed job of it once more, and **Discard**, which removes them with their data once you confirm. Both act on every failed job of it the queue keeps, however old. A job that removes itself when done keeps no failed job, so it has neither. On the Enterprise Edition, **View failures** beside a queue on **Background Queues** shows its failed jobs, with **Retry All** and **Discard All**. Only a master admin can use them, and **Admin Dashboard > OneUptime Health > Instance Logs** records each use: who, which queue and job, and how many jobs. You no longer need the queue dashboard (`ENABLE_QUEUE_DASHBOARD`) for this.

### When audit log entries could not be stored

A worker stores each audit log entry in ClickHouse. When ClickHouse refuses the insert, the job that holds the entry is tried again for about a day. A job that still fails is kept with the audit log's failed jobs, the latest 10,000 of them, however old: restarts, deploys and new workers no longer remove them. Its entries are stored nowhere else.

While the audit log keeps any, the top of **OneUptime Health** and `npm run doctor` say so, with how many entries at least: each job holds one entry or more. Once ClickHouse accepts inserts again, for example once its disk has room, choose **Retry** under that finding on the first page of **OneUptime Health**. Each job runs once more, and its entries show in the audit log once a worker stores them, timed when they are stored. On the Enterprise Edition, so does **Retry All** in the failures of the `AuditLogWrite` queue on **Background Queues**. **Discard** removes the entries for good. Only a master admin can do either, and **Admin Dashboard > OneUptime Health > Instance Logs** records each use.

### When a process keeps restarting

Every OneUptime server process (the app, and the worker, ingest and telemetry writer where they run apart) reports to Valkey every 10 seconds: its version, its memory, and how long its event loop was blocked. **Admin Dashboard > OneUptime Health > Processes** lists them, on every edition, with how each run of the last 24 hours ended: stopped, ended without a clean shutdown, crashed, or failed to start with the first line of its error. A failed start stays listed for a day, so you can still read why after you have fixed it.

The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` say when:

- a container or pod restarted 3 times or more in an hour after runs that ended without a clean shutdown, crashed or failed to start. From 10 times, it is something to fix. A rolling upgrade, a scale-out and `docker compose restart` are not counted: they stop each process cleanly, or start new pods;
- a process used more than 90% of its heap in each of its last three reports;
- a process's event loop was blocked for a second or more in each of its last three reports;
- no process of a role has reported for a while, and the last ones did not stop cleanly.

A run that ended without a clean shutdown was killed: most often for running out of memory, sometimes for a failed health check or a lost node. When it last used 90% or more of its memory, OneUptime says it probably ran out. To give a process more memory:

- **Docker Compose:** raise `APP_NODE_MAX_HEAP_MB` in `config.env` (`WORKER_NODE_MAX_HEAP_MB` or `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` for those containers), then run `npm start`. On a small server, run the low-RAM override instead: `COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml npm start`. Read what a container logged before it stopped with `docker compose logs app`.
- **Kubernetes:** raise `app.nodeMaxHeapMb` and `app.resources.limits.memory` in your values (the same under `worker`, `telemetryWriter` or `ingest` for those pods), then run `helm upgrade`. Read what a pod logged before its last restart with `kubectl logs --previous <pod>`.

With Valkey down, the page cannot list the processes, and OneUptime Health lists them among the checks it could not run.

### When parts of OneUptime run different releases or settings

After an upgrade, a part of OneUptime that did not follow it keeps running the old release: a new pod that cannot pull its image leaves the old one serving, a worker pinned to an older tag, a container that was not recreated, a global probe or Runner you started yourself. **Admin Dashboard > OneUptime Health > Versions** lists, on every edition, this server's release, build and edition, every server process, every global probe and its replicas, every global Runner, and the version PostgreSQL, ClickHouse and Valkey each report. A part on another release than the server is marked, with how to update it.

Each server process also reports what it reads of its own settings. The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` say when:

- server processes have run different versions side by side for more than 10 minutes, naming the roles and hosts on each version. A rolling upgrade replaces its pods within minutes and is not reported;
- a setting every process must share differs between them for more than 10 minutes: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` and `HTTP_PROTOCOL`, and `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` between the app, ingest and worker processes. The finding names the setting and the processes on each side, never a value. Each process compares a keyed fingerprint, never the value or a plain hash of it, and the fingerprints never leave the server;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, or a shipped `ENCRYPTION_SECRET`, is set in some processes and not others, naming them, whichever process answers;
- a setting has an invalid value in any process, naming the roles that use its default instead, such as `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- a connected global probe runs a release a minor version or more away from the server's, after the server's release has run for 10 minutes, or its replicas have run different releases side by side for 10 minutes. Pre-release and test builds of the server are not compared.

To bring every part to one release and the same settings:

- **Docker Compose:** set each setting once in `config.env`, take it out of any `docker-compose.override.yml` that sets it for one service, and run `npm start`. It recreates every container on the release `config.env` names (`APP_TAG`). `npm run update` also updates the probes and the Runner Docker Compose runs.
- **Kubernetes:** set each setting once for every component in your values, not in one component's `extraEnv`, and run `helm upgrade`. When new pods do not replace the old ones, `kubectl rollout status deployment/<name>` and `kubectl describe pod <pod>` show why. Pods that kept an old value of a Secret you changed take the new one when they restart: `kubectl rollout restart deployment/<name>`.
- **A probe or Runner you started yourself:** pull `oneuptime/probe:<release>` or `oneuptime/runner:<release>` for the server's release, and start it again.

## Passaggi successivi

:::cards
- [Docker Compose](/docs/installation/docker-compose): Installa tutti i componenti su una sola macchina.
- [Dimensionamento e pianificazione della capacità](/docs/installation/sizing): Quanta CPU, memoria e disco serve a ogni livello.
- [Sonde personalizzate](/docs/probe/custom-probe): Esegui una sonda dentro un'altra rete.
- [Edizione Enterprise](/docs/self-hosted/enterprise): Che cosa aggiungono le immagini Enterprise e come funzionano le licenze.
:::
## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Install every component on one machine.
- [Sizing & Capacity Planning](/docs/installation/sizing): How much CPU, memory and disk each tier needs.
- [Custom Probes](/docs/probe/custom-probe): Run a probe inside another network.
- [Enterprise Edition](/docs/self-hosted/enterprise): What the Enterprise images add, and how licensing works.
:::

