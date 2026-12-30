# Architecture

A self-hosted OneUptime install is a handful of containers: one ingress that every request enters through, one app image that does the work, probes that run your monitors' checks, and the data stores. This page shows how they fit together, what each one does, and which connections cross your network.

```mermaid title="A self-hosted OneUptime install"
flowchart TB
    People["People and<br/>browsers"]
    Senders["Telemetry senders:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agents"]
    Targets["What you monitor:<br/>internal<br/>and public"]
    subgraph Install["Your network"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["App<br/>dashboards,<br/>status pages,<br/>API, ingest,<br/>background jobs"]
        Runner["Global Runner"]
        Probe["Probes"]
        subgraph Data["Data stores"]
            direction LR
            Postgres[("PostgreSQL<br/>configuration,<br/>state and queues")]
            ClickHouse[("ClickHouse<br/>logs, metrics,<br/>traces")]
            Valkey[("Valkey<br/>(optional)<br/>cache, counts<br/>and locks")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"claim jobs,<br/>send results"| App
    Probe -->|"fetch work,<br/>send results"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## What this shows

- People reach OneUptime through the **ingress**, which terminates TLS and routes each request to the app: the Dashboard, status pages, the API, and every ingest endpoint telemetry is sent to.
- The **app** keeps its state and the queues of its background jobs in PostgreSQL, and telemetry in ClickHouse. Its cache, counts and locks are in Valkey (the BSD-licensed fork of Redis 7.2) where one runs, which carries the live updates too. The Helm chart runs one. Docker Compose does not unless you turn it on, and the app then keeps them itself.
- **Probes** can run inside your cluster (recommended) and/or elsewhere on your network. They can monitor:
  - Internal/private services behind your firewall.
  - External/public resources on the internet.
- Probe results are sent to the app, queued in PostgreSQL, and processed by the background jobs into your data stores. A probe elsewhere on your network reaches the app through the ingress, at your OneUptime URL.
- Telemetry (metrics, traces, logs and more) is ingested by the same app and stored in ClickHouse.

> [!NOTE]
> If you use external PostgreSQL, Valkey (or Redis), or ClickHouse instead of the built-in ones, the app connects to your external endpoints instead. The logical flow remains the same.

## The components

| Component | Docker Compose service | Helm chart | What it does |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Terminates TLS, serves your hostname and status page domains, and routes every request to the app. |
| App | `app` | `app` | The Dashboard, status pages, API and ingest endpoints, and, unless you split them off, the background jobs. |
| Worker | Part of `app` | `worker` (off by default) | The background jobs, in pods of their own, so heavy queue processing never competes with API requests. |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | Part of `app` | `telemetryWriter` (off by default) | A fixed-size tier that makes every ClickHouse insert, so inserts stay bounded however far the workers scale. |
| Probe | `probe-1` | `probes` | Runs monitor checks and sends the results back. Every bundled probe is a global probe all projects can use. |
| Browser runner | `browser-runner` | `browserRunner` of each of `probes` | The browsers a probe runs its synthetic monitors in, beside the probe. Only that probe reaches it. |
| Global Runner | `global-runner` | `globalRunner` | A [global Runner](/docs/runbooks/agents#global-runners): it runs the JavaScript steps of every project that picks no Runner of its own, each in a sandbox that reaches the internet only, and OneUptime AI's code fixes in every code repository that picks none. It holds its own key and nothing else of the server's. Bash, SSH and kubectl steps run on [Runners](/docs/runbooks/agents) you install where they should run. |
| PostgreSQL | `postgres` | `postgresql`, or `postgresOperator.cnpg` | Projects, monitors, incidents, users and every other setting and state. The queues of the background jobs. |
| ClickHouse | `clickhouse` | `clickhouse`, or `clickhouseOperator.altinity` | Logs, metrics, traces, exceptions, profiles and monitor logs. |
| Valkey | `valkey` | `valkey`, off by default | The cache, counts, locks and short-lived state such as pending push receipts, where one runs. More than one replica of the app needs it. |
| ClamAV | `clamav` | `clamav` (off by default) | Scans the files people send for malware before they are stored. It runs only when you turn it on: `COMPOSE_PROFILES=clamav` with Docker Compose, `clamav.enabled` with Helm. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (off by default) | Places OneUptime's phone calls through your own SIP phone system, with the speech made on the server, for an installation that cannot reach a phone provider (see [Air-Gapped SMS and Calls](/docs/self-hosted/air-gapped-sms-and-calls)). It runs only when you turn it on: `COMPOSE_PROFILES=sip-voice-gateway` with Docker Compose, `sipVoiceGateway.enabled` with Helm. |

All of the app's roles are the same image: Docker Compose runs them in one `app` container, and the Helm chart can run the worker and the telemetry writer as deployments of their own. To size each tier, see [Sizing & Capacity Planning](/docs/installation/sizing).

## The background jobs

Most of what OneUptime does on its own runs as background jobs, through queues in PostgreSQL: on-call paging and escalations, heartbeat checks, subscriber notifications, probe results, workflows, runbooks, and the alerts OneUptime sends its master admins about itself.

A server works the queues unless it runs with `DISABLE_QUEUE_WORKERS=true`:

- **Docker Compose:** the `app` container works them. With the `worker` profile of `docker-compose.scale.yml`, set `DISABLE_QUEUE_WORKERS=true`, and the `worker` containers work them instead.
- **Kubernetes:** the `app` pods work them. With `worker.enabled`, the chart sets `DISABLE_QUEUE_WORKERS=true` on the `app` pods, and the `<release>-worker` pods work them instead.

`WORKER_QUEUES` names the queues a server takes jobs from, so that the jobs that page people run apart from the bulk telemetry. From the medium scale profile up, the chart runs `<release>-critical-worker` pods, which take on-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups alone (`WORKER_QUEUES=critical`), and the `app` and `worker` pods leave those queues to them (`WORKER_QUEUES=-critical`): a flood of telemetry then cannot slow paging. On Docker Compose, the `critical-worker` profile of `docker-compose.scale.yml` does the same.

On the Enterprise Edition, **Admin Dashboard > OneUptime Health > Background Queues** shows how many workers take each queue's jobs, and the release each runs.

### When no server works the queues

When no server takes jobs from a queue, its jobs wait and none runs, yet the queue looks calm: of each scheduled job only one run waits there, its next, so hardly anything counts as waiting. The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name such queues, as something to fix when on-call paging or notifications are among them. They also say when a queue's scheduled jobs are more than five minutes late though a worker is connected, and when OneUptime's own checks, which send master admins their alerts and capacity emails, have not run for 15 minutes.

To have a server work the queues again:

- **Docker Compose:** set `DISABLE_QUEUE_WORKERS=false` in `config.env`, so the `app` container works them. Or keep the `worker` containers: put `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` and `COMPOSE_PROFILES=worker` in `config.env`, so `npm start` and `npm run update` keep them. Then run `npm start`. If the `worker` containers run, read their log with `npm run logs -- worker`.
- **Kubernetes:** see why the worker pods take no jobs:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Pods that keep restarting are often short of memory: raise `worker.resources`, then run `helm upgrade`.

When the queues are the ones `WORKER_QUEUES=-critical` leaves to the critical workers (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` and `RecordCreatedFollowUp`), the fix names the critical workers instead. On Docker Compose, check that `COMPOSE_PROFILES` names `critical-worker`, run `npm start`, and read their log with `npm run logs -- critical-worker`: the jobs of those queues say there why they fail. On Kubernetes, see why the `<release>-critical-worker` pods take no jobs the same way, and in their log why the jobs of those queues fail; raise `criticalWorker.resources` for pods that keep restarting. When the critical workers fall behind, OneUptime Health names `CRITICAL_WORKER_REPLICAS` on Docker Compose, and `criticalWorker.keda.maxReplicas` or `criticalWorker.replicaCount` on Kubernetes.

OneUptime counts the workers in PostgreSQL, where each of them says every 30 seconds that it takes a queue's jobs. When that cannot be read, OneUptime says so rather than call the queues healthy: the top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name **Queue workers** as a check that could not run, and the Background Queues page shows their workers as unknown.

### When a scheduled job stops or keeps failing

OneUptime runs some 240 scheduled jobs on these queues: on-call escalations, heartbeat checks, retention, certificate renewal and, on the Enterprise Edition, backups. Each run records when it started, how long it took and how it ended, in PostgreSQL, whether or not you send OneUptime's own telemetry anywhere. **Admin Dashboard > OneUptime Health > Scheduled Jobs** lists every job, on every edition, with its schedule, its last run, how that ended, and how many runs in a row failed.

The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name:

- a job that has not started for three of its intervals: its next run may not have been queued. A job on a queue no server works is left to that queue's finding, above.
- a job whose last three runs failed or ran out of time, with its last error. A run that fails is not run again: the job's next scheduled run is the retry.
- a job whose last three runs were skipped because its previous run was still going: a run takes longer than the job's schedule allows, so the job runs less often than its schedule says.

A job that has not started, or keeps failing, is something to fix when it is an on-call, escalation or heartbeat job, and worth a look otherwise. A job that is skipped is worth a look. A job its dispatcher runs only when it has work, such as an owner notification job, is never said not to run: its dispatcher is. On a new install, a job with no run recorded is not named until three of its intervals have passed.

A job that stopped runs again once its next run is queued: each server that takes jobs from the queues puts the next run of every job there as it starts, and puts a run that is gone there again within seconds of its due time. It logs each run it could not queue as an error, with `Could not queue the run of`. To see why a job fails, read the log of those servers for the job's name:

- **Docker Compose:** `npm run logs -- app`, or `npm run logs -- worker` when the `worker` containers work the queues.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, or `kubectl logs deploy/<release>-worker` when `worker.enabled` is set.

### When background jobs keep failing

Each background job that fails for good, after its last try, is kept in PostgreSQL by its queue, with its data, its last error and the last lines it logged, secrets taken out of both. A queue keeps its latest 100 failed jobs, `MonitorIngest` and `TelemetryMonitorEvaluation` their latest 50, and the audit log more, as told below. A run that stops at its time limit and returns within its grace is not a failure.

**Admin Dashboard > OneUptime Health > Background Queues** lists, on every edition, the background jobs that failed in the last hour: how many times each failed in the last 15 minutes and in the hour, when it first and last failed, and why it last failed. It counts the failed jobs the queue keeps, no more. When 10 or more jobs of one queue failed in the last 15 minutes, the top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name that queue, the job that failed last and its error, as worth a look. On the Enterprise Edition, **Admin Dashboard > OneUptime Health > Background Queues** shows that queue as failing, and a queue with fewer failures in the last hour with how many. The failed jobs a queue keeps, however old, no longer make it red.

To see why the jobs fail, read the error the list shows, then the log of the servers that work the queues, with the commands above: each failure is logged as `Queue job failed`, with the job's name. Fix what the error names, often a mail server, a webhook or another service that refuses OneUptime. Once the jobs stop failing, the counts fall as the hour passes.

Once you have fixed it, run the failed jobs again. Each job in the list has **Retry**, which runs each failed job of it once more, and **Discard**, which removes them with their data once you confirm. Both act on every failed job of it the queue keeps, however old. On the Enterprise Edition, **View failures** beside a queue on **Background Queues** shows its failed jobs, with **Retry All** and **Discard All**. Only a master admin can use them, and **Admin Dashboard > OneUptime Health > Health log** records each use: who, which queue and job, and how many jobs. You no longer need the queue dashboard (`ENABLE_QUEUE_DASHBOARD`) for this.

### When audit log entries could not be stored

A worker stores each audit log entry in ClickHouse. When ClickHouse refuses the insert, the job that holds the entry is tried again for about a day. A job that still fails is kept with the audit log's failed jobs, the latest 10,000 of them, however old: restarts, deploys and new workers no longer remove them. Its entries are stored nowhere else.

While the audit log keeps any, the top of **OneUptime Health** and `npm run doctor` say so, with how many entries at least: each job holds one entry or more. Once ClickHouse accepts inserts again, for example once its disk has room, choose **Retry** under that finding on the first page of **OneUptime Health**. Each job runs once more, and its entries show in the audit log once a worker stores them, timed when they are stored. On the Enterprise Edition, so does **Retry All** in the failures of the `AuditLogWrite` queue on **Background Queues**. **Discard** removes the entries for good. Only a master admin can do either, and **Admin Dashboard > OneUptime Health > Health log** records each use.

### When a process keeps restarting

Every OneUptime server process (the app, and the worker, ingest and telemetry writer where they run apart) reports to Valkey every 10 seconds: its version, its memory, and how long its event loop was blocked. **Admin Dashboard > OneUptime Health > Processes** lists them, on every edition, with how each run of the last 24 hours ended: stopped, ended without a clean shutdown, crashed, or failed to start with the first line of its error. A failed start stays listed for a day, so you can still read why after you have fixed it.

The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` say when:

- a container or pod restarted 3 times or more in an hour after runs that ended without a clean shutdown, crashed or failed to start. From 10 times, it is something to fix. A rolling upgrade, a scale-out and `docker compose restart` are not counted: they stop each process cleanly, or start new pods;
- a process used more than 90% of its container's memory limit in each of its last three reports, or one of an older release, which runs Node.js, more than 90% of its heap;
- a process's event loop was blocked for a second or more in each of its last three reports;
- no process of a role has reported for a while, and the last ones did not stop cleanly.

A run that ended without a clean shutdown was killed: most often for running out of memory, sometimes for a failed health check or a lost node. When it last used 90% or more of its memory, OneUptime says it probably ran out. To give a process more memory:

- **Docker Compose:** OneUptime's containers have no memory limit, so give the server more memory. On a small server, turn on the low-RAM profile instead: set `ONEUPTIME_COMPOSE_OVERLAY=low-ram` and `SERVER_PRODUCTS=monitoring-and-status-pages` in `config.env`, then run `npm start`. With that profile on, each container has a memory limit: to raise the app's, set `mem_limit` under `app` in `docker-compose.override.yml`, then run `npm start`. Read what a container logged before it stopped with `docker compose logs app`.
- **Kubernetes:** raise `app.resources.limits.memory` in your values (the same under `worker`, `telemetryWriter` or `ingest` for those pods), then run `helm upgrade`. Read what a pod logged before its last restart with `kubectl logs --previous <pod>`.

With Valkey down, the page cannot list the processes, and OneUptime Health lists them among the checks it could not run.

### When parts of OneUptime run different releases or settings

After an upgrade, a part of OneUptime that did not follow it keeps running the old release: a new pod that cannot pull its image leaves the old one serving, a worker pinned to an older tag, a container that was not recreated, a global probe or Runner you started yourself. **Admin Dashboard > OneUptime Health > Versions** lists, on every edition, this server's release, build and edition, every server process, every global probe and its replicas, every global Runner, and the version PostgreSQL, ClickHouse and Valkey each report. A part on another release than the server is marked, with how to update it.

**Admin Dashboard > OneUptime Health > Global Probes** lists the global probes and global Runners together, on every edition: whether each is connected, its release against the server's, and when it was last seen. A global probe's row also says when it is behind, how many of its replicas report, how many of those are in trouble, how busy they are, how many results they dropped, and the autoscaler that runs them. The findings of OneUptime Health that name a probe or a Runner are on its row, each opening the overview, where its fix is. While Runbooks and Code are both switched off, no work runs on a Runner, so none is listed.

**Admin Dashboard > OneUptime Health > Global Probes** lists, on every edition, under **Probe replicas**, each replica of each connected probe that reported in the last 5 minutes, with what it reported: its release, when it last reported, what is wrong with it and since when it runs, how many checks, synthetic browser checks and network device polls it runs at once of how many it may, the results waiting to be sent and those it dropped since it started, its longest stall, its memory, and whether it can ping and run a browser. The number a finding of OneUptime Health is about is marked: in red where results or checks were lost, in amber otherwise. OneUptime Health reads the replicas of every connected global probe first, then those of the custom probes that reported last, up to 200 probes in all, so a global probe's findings are never left out where many custom probes are connected.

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

## Connections out of your network

Five connections are made unless you change a setting:

- Once a day, the app asks GitHub's API (`api.github.com`) whether a newer release is out. It also reads the security advisories OneUptime published, so your master admins are told when one affects the version you run ([Update and Security Checks](/docs/self-hosted/update-checks)). To turn this off, set `updateCheck.disabled: true` in the Helm chart, or `DISABLE_UPDATE_CHECK=true` in `config.env` on Docker Compose.
- Once a day, the app tells `oneuptime.com` your install's address and the version it runs, so OneUptime knows which installs still run a release with a security issue. Nothing about your users, projects or monitoring data is sent. To turn this off, set `instanceCheckIn.disabled: true` in the Helm chart, or `DISABLE_INSTANCE_CHECK_IN=true` in `config.env` on Docker Compose.
- Signing up with “Notify me about security patches and new releases” ticked, as it is at first, sends the person's name and email, any company and phone number they gave, and your install's address and version to `oneuptime.com`. Untick it on a network without internet access. With the daily call above turned off, the form no longer offers it, and nothing is sent.
- On Kubernetes, probes fall back to the public resolvers `8.8.8.8` and `1.1.1.1` after your cluster's own DNS. Set `dnsConfig.nameservers` to `[]` to keep every lookup on your own DNS.
- Each probe asks google.com, facebook.com, microsoft.com, youtube.com and apple.com whether it still reaches the internet: when it starts, every ten minutes, and after a failed check of a public address ([When a probe loses its internet access](/docs/probe/custom-probe#when-a-probe-loses-its-internet-access)). To turn this off, set `probes.<name>.internetAccessCheckEnabled: false` in the Helm chart, or `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` in `config.env` on Docker Compose.

Everything else reaches out only when you turn it on, and each has a page that names the exact addresses to allow:

| Outbound connection | Used for | Where to read more |
| --- | --- | --- |
| Email (SMTP, or SendGrid's API) | Notifications and invitations | [SMTP](/docs/emails/smtp) |
| Twilio | SMS and phone calls | [Twilio Integration](/docs/self-hosted/twilio-integration) |
| OneUptime's push relay, Expo, or the push server of a phone without Google | Mobile push notifications | [Push Notifications](/docs/self-hosted/push-notifications) |
| Slack and Microsoft Teams | Workspace notifications and actions | [Slack Integration](/docs/self-hosted/slack-integration) |
| An LLM provider, such as OpenAI, Anthropic, Microsoft Foundry, or a model you run yourself | OneUptime AI | [LLM Providers](/docs/ai/llm-provider) |
| `oneuptime.com` | Activating an Enterprise license online | [Enterprise Edition](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certificates OneUptime orders itself: for your install's address with `PROVISION_SSL=true` (`ssl.provision` in the Helm chart), and for status pages' own domains | [Status page certificates](/docs/status-pages/branding-and-domains#ssl-certificates) |
| The issuer of a certificate, at the address the certificate names | Asking whether it has revoked the certificate of an `https` address one of your monitors checks | [SSL Certificate Monitor](/docs/monitor/ssl-certificate-monitor) |
| ClamAV's signature updates, from `database.clamav.net` | Malware scanning of the files people send, once you turn on the ClamAV bundled with OneUptime | [Malware scanning](/docs/forms/sharing-and-security#malware-scanning) |
| The heartbeat URL you set, such as an Incoming Request monitor's on OneUptime Cloud | Telling someone outside OneUptime when it, its databases or its workers stop | [Watch OneUptime from outside](/docs/installation/docker-compose#watch-oneuptime-from-outside) |

Connections the other way - SendGrid delivering inbound email, Slack and Microsoft Teams calling back - need the ingress to be reachable from the internet. Which private addresses the app and the probes may reach is up to you: see [Private Network Access](/docs/self-hosted/private-network-access).

OneUptime's logo travels inside every email it sends, so it shows even on a network without internet access, and opening an email asks no other host for it. A logo you upload yourself travels inside the email too: your own logo when it is a PNG, JPEG or GIF, and a status page's logo when it is a PNG, JPEG, GIF, WebP or SVG, which OneUptime makes into an image sized for the email's header. Any other image you upload is shown from your OneUptime URL, which the people who read those emails need to be able to reach, and so is a status page's SVG logo whose words are text rather than shapes.

## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Install every component on one machine.
- [Sizing & Capacity Planning](/docs/installation/sizing): How much CPU, memory and disk each tier needs.
- [Custom Probes](/docs/probe/custom-probe): Run a probe inside another network.
- [Enterprise Edition](/docs/self-hosted/enterprise): What the Enterprise images add, and how licensing works.
:::
