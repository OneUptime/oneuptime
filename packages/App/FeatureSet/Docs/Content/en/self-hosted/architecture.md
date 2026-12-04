# Architecture

A self-hosted OneUptime install is a handful of containers: one ingress that every request enters through, one app image that does the work, probes that run your monitors' checks, and three data stores. This page shows how they fit together, what each one does, and which connections cross your network.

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
            Postgres[("PostgreSQL<br/>configuration<br/>and state")]
            ClickHouse[("ClickHouse<br/>logs, metrics,<br/>traces")]
            Valkey[("Valkey<br/>cache and<br/>queues")]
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
- The **app** reads and writes its state in PostgreSQL, keeps telemetry in ClickHouse, and uses Valkey (the BSD-licensed fork of Redis 7.2) for caching and for the queues its background jobs work through.
- **Probes** can run inside your cluster (recommended) and/or elsewhere on your network. They can monitor:
  - Internal/private services behind your firewall.
  - External/public resources on the internet.
- Probe results are sent to the app, queued in Valkey, and processed by the background jobs into your data stores. A probe elsewhere on your network reaches the app through the ingress, at your OneUptime URL.
- Telemetry (metrics, traces, logs and more) is ingested by the same app and stored in ClickHouse.

> [!NOTE]
> If you use external PostgreSQL, Valkey (or Redis), or ClickHouse instead of the built-in ones, the app connects to your external endpoints instead. The logical flow remains the same.

## The components

| Component | Docker Compose service | Helm chart | What it does |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Terminates TLS, serves your hostname and status page domains, and routes every request to the app. |
| App | `app` | `app` | The Dashboard, status pages, API and ingest endpoints, and, unless you split them off, the background jobs. |
| Worker | Part of `app` | `worker` (off by default) | The background jobs, in pods of their own, so heavy queue processing never competes with API requests. |
| Telemetry writer | Part of `app` | `telemetryWriter` (off by default) | A fixed-size tier that makes every ClickHouse insert, so inserts stay bounded however far the workers scale. |
| Probe | `probe-1` | `probes` | Runs monitor checks and sends the results back. Every bundled probe is a global probe all projects can use. |
| Global Runner | `global-runner` | `globalRunner` | A [global Runner](/docs/runbooks/agents#global-runners): it runs the JavaScript steps of every project that picks no Runner of its own, each in a sandbox that reaches the internet only, and OneUptime AI's code fixes in every code repository that picks none. It holds its own key and nothing else of the server's. Bash, SSH and kubectl steps run on [Runners](/docs/runbooks/agents) you install where they should run. |
| PostgreSQL | `postgres` | `postgresql`, or `postgresOperator.cnpg` | Projects, monitors, incidents, users and every other setting and state. |
| ClickHouse | `clickhouse` | `clickhouse`, or `clickhouseOperator.altinity` | Logs, metrics, traces, exceptions, profiles and monitor logs. |
| Valkey | `valkey` | `valkey` | The cache, the job queues and short-lived state such as pending push receipts. |
| ClamAV | `clamav` | `clamav` (off by default) | Scans the files people send for malware before they are stored. It runs only when you turn it on: `COMPOSE_PROFILES=clamav` with Docker Compose, `clamav.enabled` with Helm. |

All of the app's roles are the same image: Docker Compose runs them in one `app` container, and the Helm chart can run the worker and the telemetry writer as deployments of their own. To size each tier, see [Sizing & Capacity Planning](/docs/installation/sizing).

## The background jobs

Most of what OneUptime does on its own runs as background jobs, through queues in Valkey: on-call paging and escalations, heartbeat checks, subscriber notifications, probe results, telemetry, workflows, runbooks, and the alerts OneUptime sends its master admins about itself.

A server works the queues unless it runs with `DISABLE_QUEUE_WORKERS=true`:

- **Docker Compose:** the `app` container works them. With the `worker` profile of `docker-compose.scale.yml`, set `DISABLE_QUEUE_WORKERS=true`, and the `worker` containers work them instead.
- **Kubernetes:** the `app` pods work them. With `worker.enabled`, the chart sets `DISABLE_QUEUE_WORKERS=true` on the `app` pods, and the `<release>-worker` pods work them instead.

On the Enterprise Edition, **Admin Dashboard > OneUptime Health > Background Queues** shows how many workers take each queue's jobs, and the release each runs.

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

## Connections out of your network

Four connections are made unless you change a setting:

- Once a day, the app asks GitHub's API (`api.github.com`) whether a newer release is out. It also reads the security advisories OneUptime published, so your master admins are told when one affects the version you run ([Update and Security Checks](/docs/self-hosted/update-checks)). To turn this off, set `updateCheck.disabled: true` in the Helm chart, or `DISABLE_UPDATE_CHECK=true` in `config.env` on Docker Compose.
- Once a day, the app tells `oneuptime.com` your install's address and the version it runs, so OneUptime knows which installs still run a release with a security issue. Nothing about your users, projects or monitoring data is sent. To turn this off, set `instanceCheckIn.disabled: true` in the Helm chart, or `DISABLE_INSTANCE_CHECK_IN=true` in `config.env` on Docker Compose.
- Signing up with “Notify me about security patches and new releases” ticked, as it is at first, sends the person's name and email, any company and phone number they gave, and your install's address and version to `oneuptime.com`. Untick it on a network without internet access. With the daily call above turned off, the form no longer offers it, and nothing is sent.
- On Kubernetes, probes fall back to the public resolvers `8.8.8.8` and `1.1.1.1` after your cluster's own DNS. Set `dnsConfig.nameservers` to `[]` to keep every lookup on your own DNS.

Everything else reaches out only when you turn it on, and each has a page that names the exact addresses to allow:

| Outbound connection | Used for | Where to read more |
| --- | --- | --- |
| Email (SMTP, or SendGrid's API) | Notifications and invitations | [SMTP](/docs/emails/smtp) |
| Twilio | SMS and phone calls | [Twilio Integration](/docs/self-hosted/twilio-integration) |
| OneUptime's push relay, or Expo | Mobile push notifications | [Push Notifications](/docs/self-hosted/push-notifications) |
| Slack and Microsoft Teams | Workspace notifications and actions | [Slack Integration](/docs/self-hosted/slack-integration) |
| An LLM provider, such as OpenAI, Anthropic, Microsoft Foundry, or a model you run yourself | OneUptime AI | [LLM Providers](/docs/ai/llm-provider) |
| `oneuptime.com` | Activating an Enterprise license online | [Enterprise Edition](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certificates OneUptime orders itself: for your install's address with `PROVISION_SSL=true` (`ssl.provision` in the Helm chart), and for status pages' own domains | [Status page certificates](/docs/status-pages/branding-and-domains#ssl-certificates) |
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
