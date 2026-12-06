# Arkitektur

En egeninstallerad OneUptime består av en handfull containrar: en ingress som varje begäran kommer in genom, en app-image som gör jobbet, sonder som kör dina monitorers kontroller och tre datalager. Den här sidan visar hur de hänger ihop, vad var och en gör och vilka anslutningar som korsar ditt nätverk.

```mermaid title="En egeninstallerad OneUptime"
flowchart TB
    People["Personer och<br/>webbläsare"]
    Senders["Telemetriavsändare:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agenter"]
    Targets["Det du<br/>övervakar:<br/>internt<br/>och publikt"]
    subgraph Install["Ditt nätverk"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["App<br/>instrumentpaneler,<br/>statussidor,<br/>API, inmatning,<br/>bakgrundsjobb"]
        Runner["Global Runner"]
        Probe["Sonder"]
        subgraph Data["Datalager"]
            direction LR
            Postgres[("PostgreSQL<br/>konfiguration<br/>och tillstånd")]
            ClickHouse[("ClickHouse<br/>loggar,<br/>mätvärden,<br/>spår")]
            Valkey[("Valkey<br/>cache och<br/>köer")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"ta jobb,<br/>skicka<br/>resultat"| App
    Probe -->|"hämta arbete,<br/>skicka<br/>resultat"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Det här visar bilden

- Personer når OneUptime genom **ingressen**, som avslutar TLS och skickar varje begäran vidare till appen: Dashboard, statussidorna, API:et och varje inmatningsslutpunkt som telemetri skickas till.
- **Appen** läser och skriver sitt tillstånd i PostgreSQL, sparar telemetri i ClickHouse och använder Valkey (den BSD-licensierade forken av Redis 7.2) som cache och för de köer som dess bakgrundsjobb arbetar sig igenom.
- **Sonder** kan köras i ditt kluster (rekommenderas) och/eller någon annanstans i ditt nätverk. De kan övervaka:
  - Interna/privata tjänster bakom din brandvägg.
  - Externa/publika resurser på internet.
- Sondresultat skickas till appen, köas i Valkey och bearbetas av bakgrundsjobben in i dina datalager. En sond någon annanstans i ditt nätverk når appen genom ingressen, på din OneUptime-URL.
- Telemetri (mätvärden, spår, loggar och mer) tas emot av samma app och lagras i ClickHouse.

> [!NOTE]
> Om du använder en extern PostgreSQL, Valkey (eller Redis) eller ClickHouse i stället för de medföljande ansluter appen i stället till dina externa slutpunkter. Det logiska flödet förblir detsamma.

## Komponenterna

| Komponent | Docker Compose-tjänst | Helm-chart | Vad den gör |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Avslutar TLS, betjänar ditt värdnamn och dina statussidors domäner och skickar varje begäran vidare till appen. |
| App | `app` | `app` | Dashboard, statussidorna, API- och inmatningsslutpunkterna och, om du inte delar upp dem, bakgrundsjobben. |
| Worker | En del av `app` | `worker` (av som standard) | Bakgrundsjobben i egna poddar, så att tung köbearbetning aldrig konkurrerar med API-begäranden. |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | En del av `app` | `telemetryWriter` (av som standard) | En nivå med fast storlek som gör varje ClickHouse-insättning, så att insättningarna håller sig begränsade hur långt workers än skalar. |
| Sond | `probe-1` | `probes` | Kör monitorkontroller och skickar tillbaka resultaten. Varje medföljande sond är en global sond som alla projekt kan använda. |
| Global Runner | `global-runner` | `globalRunner` | En [global Runner](/docs/runbooks/agents#globala-runners): den kör JavaScript-stegen i alla projekt som inte väljer en egen Runner, vart och ett i en sandlåda som bara når internet, och OneUptime AI:s kodkorrigeringar i varje kodrepository som inte väljer någon. Den har sin egen nyckel och inget annat från servern. Bash-, SSH- och kubectl-steg körs på [Runners](/docs/runbooks/agents) som du installerar där de ska köras. |
| PostgreSQL | `postgres` | `postgresql`, eller `postgresOperator.cnpg` | Projekt, monitorer, incidenter, användare och alla andra inställningar och tillstånd. |
| ClickHouse | `clickhouse` | `clickhouse`, eller `clickhouseOperator.altinity` | Loggar, mätvärden, spår, undantag, profiler och monitorloggar. |
| Valkey | `valkey` | `valkey` | Cachen, jobbköerna och kortlivat tillstånd som väntande push-kvitton. |
| ClamAV | `clamav` | `clamav` (av som standard) | Söker igenom filerna som folk skickar efter skadlig kod innan de sparas. Körs bara när du slår på den: `COMPOSE_PROFILES=clamav` med Docker Compose, `clamav.enabled` med Helm. |

Alla appens roller är samma image: Docker Compose kör dem i en enda `app`-container, och Helm-chartet kan köra worker och telemetry writer som egna deployments. Hur du dimensionerar varje nivå står i [Dimensionering och kapacitetsplanering](/docs/installation/sizing).

## Anslutningar ut från ditt nätverk

Fyra anslutningar görs om du inte ändrar en inställning:

- En gång om dagen frågar appen GitHubs API (`api.github.com`) om en nyare version har kommit. Den läser också de säkerhetsmeddelanden som OneUptime har publicerat, så att dina huvudadministratörer får veta när ett av dem berör den version du kör ([Uppdaterings- och säkerhetskontroller](/docs/self-hosted/update-checks)). Du stänger av det med `updateCheck.disabled: true` i Helm-chartet, eller med `DISABLE_UPDATE_CHECK=true` i `config.env` med Docker Compose.
- En gång om dagen meddelar appen `oneuptime.com` din installations adress och vilken version den kör, så att OneUptime vet vilka installationer som fortfarande kör en version med ett säkerhetsproblem. Inget om dina användare, projekt eller övervakningsdata skickas. Du stänger av det med `instanceCheckIn.disabled: true` i Helm-chartet, eller med `DISABLE_INSTANCE_CHECK_IN=true` i `config.env` med Docker Compose.
- Registrerar sig någon med ”Meddela mig om säkerhetsuppdateringar och nya versioner” markerad, som den är från början, skickas personens namn och e-post, eventuellt företag och telefonnummer samt din installations adress och version till `oneuptime.com`. Avmarkera den i ett nätverk utan internetåtkomst. När det dagliga anropet ovan är avstängt visar formuläret inte längre rutan, och inget skickas.
- På Kubernetes faller sonder tillbaka på de publika resolvrarna `8.8.8.8` och `1.1.1.1` efter klustrets egen DNS. Sätt `dnsConfig.nameservers` till `[]` för att hålla alla uppslag på din egen DNS.

Allt annat ansluter bara utåt när du slår på det, och var och en har en sida som anger exakt vilka adresser som ska tillåtas:

| Utgående anslutning | Används till | Läs mer |
| --- | --- | --- |
| E-post (SMTP, eller SendGrids API) | Aviseringar och inbjudningar | [SMTP](/docs/emails/smtp) |
| Twilio | SMS och telefonsamtal | [Twilio-integration](/docs/self-hosted/twilio-integration) |
| OneUptimes push-relä, eller Expo | Mobila push-aviseringar | [Push-aviseringar](/docs/self-hosted/push-notifications) |
| Slack och Microsoft Teams | Aviseringar och åtgärder i arbetsytan | [Slack-integration](/docs/self-hosted/slack-integration) |
| En LLM-leverantör, som OpenAI, Anthropic, Microsoft Foundry eller en modell du kör själv | OneUptime AI | [LLM-leverantörer](/docs/ai/llm-provider) |
| `oneuptime.com` | Aktivera en Enterprise-licens online | [Enterprise Edition](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certifikat som OneUptime själv beställer: för installationens adress med `PROVISION_SSL=true` (`ssl.provision` i Helm-chartet) och för statussidors egna domäner | [Statussidors certifikat](/docs/status-pages/branding-and-domains#ssl-certifikat) |
| ClamAV:s signaturuppdateringar, från `database.clamav.net` | Skanning efter skadlig kod i filer som skickas, när du slår på den ClamAV som följer med OneUptime | [Skanning efter skadlig kod](/docs/forms/sharing-and-security#skanning-efter-skadlig-kod) |

Anslutningar åt andra hållet – SendGrid som levererar inkommande e-post, Slack och Microsoft Teams som anropar tillbaka – kräver att ingressen går att nå från internet. Vilka privata adresser appen och sonderna får nå bestämmer du: se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access).

OneUptimes logotyp finns inuti varje e-postmeddelande som OneUptime skickar, så den visas även i ett nätverk utan internetåtkomst, och när ett meddelande öppnas efterfrågas ingenting från någon annan värd. En logotyp som du laddar upp själv finns också inuti meddelandet: din egen logotyp när den är en PNG, JPEG eller GIF, och en statussidas logotyp när den är en PNG, JPEG, GIF, WebP eller SVG, som OneUptime gör om till en bild i storlek med meddelandets sidhuvud. Alla andra bilder som du laddar upp visas från din OneUptime-URL, som de som läser meddelandena måste kunna nå, och detsamma gäller en statussidas SVG-logotyp vars ord är text och inte former.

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

## Nästa steg

:::cards
- [Docker Compose](/docs/installation/docker-compose): Installera alla komponenter på en maskin.
- [Dimensionering och kapacitetsplanering](/docs/installation/sizing): Hur mycket CPU, minne och disk varje nivå behöver.
- [Egna sonder](/docs/probe/custom-probe): Kör en sond i ett annat nätverk.
- [Enterprise Edition](/docs/self-hosted/enterprise): Vad Enterprise-images lägger till och hur licensiering fungerar.
:::
## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Install every component on one machine.
- [Sizing & Capacity Planning](/docs/installation/sizing): How much CPU, memory and disk each tier needs.
- [Custom Probes](/docs/probe/custom-probe): Run a probe inside another network.
- [Enterprise Edition](/docs/self-hosted/enterprise): What the Enterprise images add, and how licensing works.
:::

