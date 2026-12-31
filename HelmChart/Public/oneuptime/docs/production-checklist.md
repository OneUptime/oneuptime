# Production Readiness Checklist

Work through this page to make a OneUptime install on Kubernetes ready for real
traffic. It has three parts, and most installs need only the first.

| Part | Who needs it |
| --- | --- |
| [1. Before you go live](#1-before-you-go-live) | Every install. |
| [2. Stay up through failures](#2-stay-up-through-failures) | Installs that must keep working while a node is drained, the cluster is upgraded or a database fails. |
| [3. Scale up](#3-scale-up) | Large installs, once they show one of the signs listed there. Skip it until then. |

The settings on this page go in your `values.yaml`. Apply a change with:

```console
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

## 1. Before you go live

### Reach people

A new server cannot email or page anyone until you set it up. Sign in as the
first account (the master admin) and open `https://<host>/admin/setup`, the
Admin Dashboard's server setup checklist. It walks you through each of these,
with a test for each:

- [ ] **Set up email** under **Settings > Notifications > Emails**, then click
  **Send test email**. Until email works, OneUptime cannot send invitations,
  sign-in links or notifications.
- [ ] **Set up SMS and calls** (a Twilio account) under
  **Settings > Notifications > Call and SMS**, then click **Send test SMS** and
  **Make test call**, or choose **Use email and push only**.
- [ ] **Choose who can sign up**: turn off **Let people sign up** under
  **Settings > Authentication** once your team has its accounts.
- [ ] **Serve OneUptime over HTTPS.** Point your domain at the cluster and let
  the chart get a free Let's Encrypt certificate, which needs ports 80 and 443
  open to the internet:

  ```yaml
  host: oneuptime.example.com
  httpProtocol: https
  ssl:
    provision: true # leave this off when your own ingress or load balancer ends TLS
  ```

The [Self-Hosting Guide](https://oneuptime.com/docs/installation/self-hosting-guide)
goes through the same steps in order, from installing the chart to a test page.

### Keep your keys and passwords

The chart makes OneUptime's keys and the database passwords on the first
`helm install`, and keeps them on every `helm upgrade`. `helm uninstall`
leaves them in their Secrets, beside the databases' volumes, so installing
again under the same name reuses them (see
[Uninstalling](installation.md#uninstalling)). Set them yourself, so that
nothing can replace them, and keep a copy outside the cluster.

- [ ] **Set the keys and passwords in your values:**

  ```yaml
  oneuptimeSecret: <random string>
  encryptionSecret: <random string>
  probes:
    one:
      key: <random string>
  postgresql:
    auth:
      postgresPassword: <random string>
  clickhouse:
    auth:
      password: <random string>
  valkey:
    auth:
      password: <random string>
  ```

  **New install:** make each one with `openssl rand -hex 32` before the first
  `helm install`.

  **Already installed:** copy the values the chart made instead of making new
  ones. A new `encryptionSecret` cannot read what the old one encrypted, a new
  PostgreSQL password locks OneUptime out of its database, and a new probe key
  registers a new probe and leaves your monitors on the old one. Print them
  with:

  ```bash
  for name in secrets postgresql clickhouse valkey; do
    kubectl get secret "my-oneuptime-$name" \
      -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
  done
  ```

  | Printed as | Set it as |
  | --- | --- |
  | `oneuptime-secret` | `oneuptimeSecret` |
  | `encryption-secret` | `encryptionSecret` |
  | `register-probe-key` | `registerProbeKey` |
  | `probe-<name>` | `probes.<name>.key` |
  | `global-runner-key` | `globalRunner.key` |
  | `postgres-password` | `postgresql.auth.postgresPassword` |
  | `admin-password` | `clickhouse.auth.password` |
  | `valkey-password` | `valkey.auth.password` |

- [ ] **Deploy with Argo CD?** Set `gitops: argocd`. Argo CD renders the chart
  with `helm template`, which cannot read the keys back from the cluster, so
  without it every render makes new ones. With it, a hook Job makes the keys
  and passwords in the cluster and never changes one, the migrate Job runs
  on each sync, and growing a database's disk, changing its storage class and
  the database-layout check work as they do with `helm upgrade`. With another
  tool built on `helm template`, set
  `secrets.generateInCluster: true` if it runs Helm hooks, or take the step
  above, `globalRunner.key` included. Flux installs through Helm and keeps the
  keys as `helm upgrade` does. See
  [Argo CD and `helm template`](configuration.md#argo-cd-and-helm-template).
- [ ] **Keep your values in Git?** Keep the keys in Secrets you manage instead
  of in the file: `externalSecrets`, `probes.<name>.existingSecret`,
  `globalRunner.existingSecret`, `postgresql.auth.existingSecret`,
  `clickhouse.auth.existingSecret`, `valkey.auth.existingSecret`,
  `letsEncrypt.existingSecret`, and for web push `vapid.existingSecret.name`.
  The integrations' credentials and the other secrets you set take an
  `existingSecret` too, block by block.
  See [Application secrets](configuration.md#application-secrets),
  [Web push notifications](configuration.md#web-push-notifications) and
  [Integration credentials](configuration.md#integration-credentials).

### Pin versions

So that an upgrade happens only when you choose it:

- [ ] **Run the OneUptime version you chose.** The published chart sets
  `image.tag` to the version it was released with, so `helm upgrade` is what
  moves OneUptime to a new version and `helm rollback` takes it back. If you
  set `image.tag` yourself, set a version, not `release`: that tag follows
  every release, so any pod that restarts can come back on a newer version
  than the others, before `helm upgrade` has run its migrations. The install
  notes point out a tag that follows releases.

  ```yaml
  image:
    tag: <version>
  ```

  With `helm upgrade --reuse-values`, the previous chart's `image.tag` comes
  along and OneUptime stays on the old version: upgrade with
  `--reset-then-reuse-values` (Helm 3.14+) or pass `--set image.tag=<version>`.
  The upgrade's notes warn when that happened, name the `image.tag` left
  behind and print the command that fixes it.

- [ ] **Verify your pinned database versions.** The chart pins PostgreSQL
  (`postgresql.image.tag`), ClickHouse (`clickhouse.image.tag`), and Valkey
  (`valkey.image.tag`) to explicit versions so a restart never performs an
  unplanned major database upgrade. If you run a different PostgreSQL major
  version on an existing volume, find it with
  `kubectl exec my-oneuptime-postgresql-0 -- postgres --version` and pin
  `postgresql.image.tag` to match. With the CloudNativePG operator, pin
  `postgresOperator.cnpg.imageName` instead. ClickHouse and Valkey need nothing:
  the chart pins their versions itself (`clickhouse.image.tag`,
  `valkey.image.tag`).

### Back up your data

- [ ] **Back up PostgreSQL and ClickHouse to storage outside the cluster.** On
  the Enterprise Edition, turn on scheduled backups in the Admin Dashboard: see
  [Backups](https://oneuptime.com/docs/installation/backups). Otherwise, use
  your cloud provider's backups of the persistent volumes, or the CloudNativePG
  operator's [volume snapshot backups](databases.md#operator-managed-high-availability).
  Keep your keys (above) with the backups: what OneUptime encrypted cannot be
  read with a different `encryptionSecret`.
- [ ] **Rehearse a restore**, into a database or a cluster of its own, and
  time it. [Disaster Recovery](https://oneuptime.com/docs/installation/disaster-recovery#rehearse-a-restore)
  says how, how much each way of backing up can lose, and what losing each
  volume costs.

- [ ] **Have your backups tell OneUptime when they run.** OneUptime cannot see
  your snapshots unless they tell it, and until they do, the Backups item of
  the Admin Dashboard's **Server Setup** page cannot say whether they run.
  With `postgresOperator.cnpg.backup.enabled`, the chart tells it about
  CloudNativePG's backups itself, every hour; set
  `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` to stop it.
  Any other backup runs this each time it finishes, with `failed` in place of
  `succeeded` when it failed. It runs in the app pod, which holds the cluster
  key:

  ```console
  kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
  ```

  See
  [Tell OneUptime about your backups](https://oneuptime.com/docs/installation/kubernetes#tell-oneuptime-about-your-backups)
  for a Velero hook and a backup script that run it.

### Watch OneUptime from outside

OneUptime tells its master admins about itself from inside: when the cluster,
PostgreSQL, Valkey or the worker pods stop, nothing inside it can tell anyone.

- [ ] **Send a heartbeat to someone outside.** On OneUptime Cloud or another
  OneUptime, create an
  [Incoming Request monitor](https://oneuptime.com/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch)
  that goes offline when no request comes in, and give the chart its
  heartbeat URL. OneUptime calls it every minute while PostgreSQL, ClickHouse
  and Valkey answer and a server takes its background jobs:

  ```yaml
  selfMonitoring:
    heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  ```

  When the monitor's project requires a secret on every request, set
  `selfMonitoring.heartbeatSecret` to one of them too. The chart keeps both in a
  Secret, or reads them from one of yours: see
  [Heartbeat](configuration.md#heartbeat).

- [ ] **Point an HTTP monitor at `https://<host>/status/health`.** It answers
  `200` while nothing on the Admin Dashboard's **OneUptime Health** page needs
  fixing, and `503` while something does. `/status/database`,
  `/status/global-cache` and `/status/analytics-database` answer `200` while
  PostgreSQL, Valkey and ClickHouse do. See
  [Watch OneUptime from outside](https://oneuptime.com/docs/installation/kubernetes#watch-oneuptime-from-outside).

- [ ] **Send OneUptime's own metrics outside it, and alert on them.** Point
  `openTelemetryExporter.endpoint` at another OneUptime or a collector of
  yours, or have your Prometheus scrape them with
  `metrics.serviceMonitor.enabled` and `metrics.prometheusRule.enabled`. A job
  that keeps failing, a queue that keeps growing or a process too busy to
  answer shows there before people notice. See
  [Monitor OneUptime](https://oneuptime.com/docs/self-hosted/monitor-oneuptime).

### Stay current

- [ ] **Update OneUptime at least once a week.** We release updates every day.
  Read the [release notes](https://github.com/OneUptime/oneuptime/releases) and
  the [upgrade notes](upgrade-notes.md) (and, if you set `image.tag`
  yourself, set it to the new version), then:

  ```console
  helm repo update
  helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
  ```

- [ ] **After each upgrade, check that the database migrations finished.** They
  run in a Job. New pods wait, unready, until the migrations they need are
  done, while the old pods keep serving:

  ```console
  kubectl get jobs -l app.kubernetes.io/component=migrate
  ```

  New pods that restart every 15 minutes mean the Job has not finished: read
  its logs with `kubectl logs -l app.kubernetes.io/component=migrate`. They
  say each migration as it starts and is done, and every 30 seconds while
  one runs longer, whether it waits for a lock and which session holds it,
  whatever `logLevel` says. See
  [New pods and pending schema migrations](../../../Docs/Postgres.md#new-pods-and-pending-schema-migrations).

  The chart's diagnostic script, `./diagnose.sh`, checks this for you: a
  migrate Job that failed is critical, with its log's last lines and how to
  run it again, and so is a rollout whose new pods have not been ready for
  five minutes while the old ones serve, with the images of both. See
  [Troubleshooting](troubleshooting.md).

## 2. Stay up through failures

The chart runs one copy of each service and each database. Draining a node or
upgrading the cluster stops a service until its pod starts again elsewhere, and
a database that fails stops OneUptime until the database is back. To run
two or more replicas of each stateless service, with Pod Disruption Budgets,
PgBouncer, and resource sizing, in one flag, set `scale: medium` (or `large` /
`petabyte` for high-throughput clusters); any setting below still overrides it
individually. The databases stay single pods under every profile until
`highAvailability` is on (below).

- [ ] **Run two or more copies of `nginx` and `app`** (and `worker`, if you
  turned it on), **and turn on Pod Disruption Budgets**, so a node drain or a
  cluster upgrade never takes every copy down at once:

  ```yaml
  nginx:
    replicaCount: 2
  app:
    replicaCount: 2
  podDisruptionBudget:
    enabled: true # at most one pod of each service down at a time
  ```

  With autoscaling or KEDA on a service, set its `minReplicas` to 2 instead.
  More than three copies of a service? Also set
  `deployment.updateStrategy.rollingUpdate.maxUnavailable: 0`, so an upgrade
  keeps the old pods serving while the new ones wait for the database
  migrations.

- [ ] **Check that the copies run on different nodes.** The chart asks
  Kubernetes to spread them (`deployment.spreadReplicasAcrossNodes`, on by
  default), but only as a preference. Give the cluster at least two nodes with
  room, and after a rollout check with `kubectl get pods -o wide` that no
  service has every copy on one node. On a cluster across zones, add a zone
  rule: see
  [Spreading replicas across nodes](configuration.md#spreading-replicas-across-nodes).

- [ ] **Run PostgreSQL and ClickHouse with replicas and automatic failover**,
  under the operators the chart bundles, instead of the single built-in
  databases. On a new install, one setting does it: a primary and two
  standbys on CloudNativePG, and two ClickHouse replicas with a three-node
  Keeper on the Altinity operator
  ([High availability](databases.md#high-availability)):

  ```yaml
  highAvailability: true
  ```

  Or turn each operator on yourself:

  ```yaml
  postgresOperator:
    cnpg:
      enabled: true
      instances: 3 # one primary and two standbys
  clickhouseOperator:
    altinity:
      enabled: true
      cluster:
        replicasCount: 2 # two copies of the data
  ```

  Read [Operator-managed PostgreSQL](databases.md#operator-managed-high-availability)
  and [Operator-managed ClickHouse](databases.md#operator-managed-high-availability-1)
  before you turn them on. An operator starts a new, empty database, so an
  install that already has data moves it with `migrateFrom: standalone`, in two
  upgrades ([PostgreSQL](../../../Docs/MigratePostgresStandaloneToOperator.md),
  [ClickHouse](../../../Docs/MigrateClickhouseStandaloneToOperator.md)); the
  chart refuses the switch without it rather than start empty, and
  `highAvailability` switches nothing on such an install: its notes print the
  upgrade that starts each move. The cache Valkey stays a single pod either
  way: for one that fails over, see the last item of this part. Under a `scale`
  profile, an operator left at its stock size gets the profile's: from
  `medium` up, a primary and two standbys, and two ClickHouse replicas, with
  the shards planned for a new installation (two for `large`, four for
  `petabyte`), since a shard's data does not move later. The first install of
  CloudNativePG on a cluster takes
  [one pass](../../../Docs/Postgres.md#first-install-with-the-operator-enabled-one-pass).

- [ ] **For a cache that fails over, use a replicated Valkey of your own.**
  The chart runs the cache Valkey as one pod with every setting,
  `highAvailability` included, and OneUptime waits for it while it restarts.
  Point OneUptime at a Valkey or Redis with Sentinel instead
  ([External Valkey](databases.md#external-1)):

  ```yaml
  valkey:
    enabled: false
  externalValkey:
    sentinel:
      enabled: true
      nodes: ["sentinel-0:26379", "sentinel-1:26379", "sentinel-2:26379"]
      masterName: mymaster
  ```

## 3. Scale up

Skip this part until your install shows one of these signs:

| You see | Do this |
| --- | --- |
| Sign-ins and dashboards slow down while telemetry or other background work is busy | [Run background jobs in their own pods](#run-background-jobs-in-their-own-pods) |
| The app logs `Probe scheduling is at its limit`, or queue jobs fail with `timeout exceeded when trying to connect` | [Run background jobs in their own pods](#run-background-jobs-in-their-own-pods), then [size the Postgres connections](#size-the-postgres-connections) |
| PostgreSQL refuses connections with `sorry, too many clients already` | [Size the Postgres connections](#size-the-postgres-connections) |
| Pages, and the probes' results, arrive late while telemetry is busy | [Run paging in pods of its own](#run-paging-in-pods-of-its-own) |
| You want pods to scale with the work waiting for them | [Autoscale with KEDA](#autoscale-with-keda) |
| ClickHouse refuses queries with `TOO_MANY_SIMULTANEOUS_QUERIES` | [Keep ClickHouse inserts in budget](#keep-clickhouse-inserts-in-budget) |
| You run tens of thousands of monitors, probes log `busy handing out monitors`, or monitors are checked later than their interval | [Running many monitors](#running-many-monitors) |

### Run background jobs in their own pods

By default the `app` pods serve requests and also run the background jobs:
telemetry ingestion, notifications, incident and alert processing, and
workflows. Give the jobs pods of their own, so they never slow down requests:

```yaml
worker:
  enabled: true
```

The `app` pods then stop running jobs, and the worker runs all of them, so
never let it scale to zero. With KEDA, keep `worker.keda.minReplicas` at 1 or
more, and give the `app` pods a CPU target
(`app.keda.targetCPUUtilizationPercentage`, with `app.resources.requests.cpu`):
they no longer scale on the queue.

### Run paging in pods of its own

The workers take every queue, so a flood of telemetry makes on-call paging,
the probes' results and new incidents' follow-ups wait behind it. Give those
pods of their own (the `medium`, `large` and `petabyte` profiles do):

```yaml
criticalWorker:
  enabled: true
```

The `app` and `worker` pods then leave those queues to the critical workers,
which run two pods at least, and KEDA scales them on their own backlog. To
keep them scheduled ahead of other pods when the nodes run short, name a
PriorityClass of your cluster in `criticalWorker.priorityClassName`. See
[Critical worker tier](configuration.md#critical-worker-tier).

### Size the Postgres connections

Every `app`, `worker`, critical worker, `nginx` and telemetry writer pod opens
up to 50 connections to PostgreSQL (`deployment.databaseMaxOpenConnections`).
Added up over every pod, at the most each autoscaler allows, the total has to
stay below PostgreSQL's `max_connections`: 500 for the chart's own PostgreSQL,
which ten pods already reach.

**The chart does this sum for you.** After every install and upgrade it adds up
each service's most pods times its pool and compares the total with what
PostgreSQL (or PgBouncer) accepts, and when it does not fit it prints a warning
that names what it counted and the setting to change. For a PostgreSQL of your
own, give the chart its limit so it can check, with
`externalPostgres.maxConnections`. When it does not fit:

- **Put PgBouncer in front of PostgreSQL.** Do this once you autoscale workers,
  or with a managed PostgreSQL that limits connections, so many pods starting
  at once cannot use up the database:

  ```yaml
  pgbouncer:
    enabled: true
  ```

  Keep `pgbouncer.defaultPoolSize` and `pgbouncer.maxDbConnections` below
  PostgreSQL's `max_connections`. With a managed PostgreSQL, you can point
  `externalPostgres.host` at your provider's pooled endpoint (RDS Proxy, Neon
  `-pooler`, Supabase Supavisor) instead. In transaction mode it has to keep
  prepared statements, as PgBouncer does from 1.21 on with
  `max_prepared_statements` above 0: OneUptime does not start behind one that
  keeps none. Give it the database's own address in `externalPostgres.direct`
  too, or each background job starts up to 10 seconds late
  ([why](../../../Docs/Postgres.md#connection-pooling-with-pgbouncer-optional)).
- **Or raise `max_connections`**: see
  [Increasing max_connections](../../../Docs/Postgres.md#increasing-max_connections-for-postgres).

OneUptime Health, Health > Capacity and the master admins' alerts count the
connections the same way: every connection to PostgreSQL, other roles' too,
such as a managed service's monitoring and replication
(`pg_stat_database.numbackends`), against `max_connections` less the slots
PostgreSQL keeps for superusers (`superuser_reserved_connections`, and
`reserved_connections` from PostgreSQL 16). OneUptime is refused
`too many clients` once only those slots are left.

If the app logs `Probe scheduling is at its limit`, or queue jobs fail with
`timeout exceeded when trying to connect`, the database is slower than the
load. Run background jobs in their own pods (above): worker pods serve no
requests, so their jobs keep the whole pool. Then raise the pool together with
`max_connections`. How a pod shares its pool between requests, jobs and probes:
[How a pod shares its connections](../../../Docs/Postgres.md#how-a-pod-shares-its-connections).
PgBouncer's pool modes and TLS:
[Connection pooling with PgBouncer](../../../Docs/Postgres.md#connection-pooling-with-pgbouncer-optional).

### Autoscale with KEDA

KEDA scales pods on the work waiting for them: the `app` and `worker` pods on
the queue of background jobs, and each probe on the checks it has waiting. Turn
it on, and opt each service in:

```yaml
keda:
  enabled: true
worker:
  keda:
    enabled: true
    minReplicas: 1
    maxReplicas: 10 # count these when you size the Postgres connections
```

Decide where KEDA comes from before the first install that turns it on:

- **Your cluster already runs KEDA:** also set `keda.install: false`. A second
  KEDA collides with the one your platform team runs.
- **It does not:** the chart installs KEDA, in the same install that turns it
  on: no extra pass.

Both, step by step:
[KEDA Ops](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/Keda.md).

### Keep ClickHouse inserts in budget

Every pod that ingests telemetry (the `worker` pods, or the `app` pods while
`worker.enabled` is false) sends ClickHouse at most 4 inserts at once
(`worker.telemetryFanInMaxConcurrentInserts`), so ClickHouse sees *pods × 4*.
Keep that under about 60% of ClickHouse's `max_concurrent_queries`, so reads
and merges still get a turn. The chart's own ClickHouse allows 10000. A
ClickHouse of your own that allows 100 fits about 15 such pods.

The chart checks this one too, after every install and upgrade, and warns when
the inserts at full scale-out would not fit. For a ClickHouse of your own, give
it the limit with `externalClickhouse.maxConcurrentQueries` (ClickHouse's own
default is 100).

To grow past that, lower `telemetryFanInMaxConcurrentInserts` as you add pods,
or turn on the telemetry writer tier: a fixed-size deployment that makes the
telemetry inserts for every other pod, so ClickHouse sees the same number of
inserts however many workers run:

```yaml
telemetryWriter:
  enabled: true
  replicaCount: 2 # ClickHouse then sees at most 2 × 4 inserts at once
```

Size the writer tier to what ClickHouse can take, with the same 60% rule, and
never scale it on the queue: when it is full it answers 429, the workers retry,
and the backlog waits in the queue. Batch sizes, the tier's own autoscaling and
memory, and how durable an insert is:
[Sizing ClickHouse inserts](configuration.md#sizing-clickhouse-inserts).

### Running many monitors

Each worker of each probe asks the `app` pods for the monitors that are due,
in batches, and each due monitor is handed to exactly one of them. What to set
for tens of thousands of monitors, measured with 39,700 (28,200 checked every
minute and 11,500 every five) on one probe of 20 replicas, every database
statement made 50 or 100 ms slower than on an idle machine, as on a busy one
([the benchmark](https://github.com/OneUptime/oneuptime/blob/main/packages/App/scripts/benchmark-probe-dispatch.ts)):

- **Hand monitors out in bigger batches.** Raise each probe's
  `monitorFetchLimit` from 10 to 50. A request then hands out five times as
  many monitors for about the same cost. With three `app` pods and
  statements 50 ms slower, each minute's 28,200 monitors were handed out
  within 14 to 19 seconds of coming due, against 38 to 44 seconds with 10,
  and the 39,700 due at once every five minutes within 19 seconds, against
  57. A probe replica then runs up to `monitoringWorkers` ×
  `monitorFetchLimit` checks at once, 150 with 3 workers: give its pods the
  memory for that, or more replicas.

  ```yaml
  probes:
    one:
      monitoringWorkers: 3
      monitorFetchLimit: 50
  ```

- **Keep `app.probeSchedulingMaxConcurrentRequests` at its default**, a fifth
  of a pod's PostgreSQL pool: 10 of 50. It is per `app` pod, so pods you add
  bring their own slots. With all 39,700 due at once and statements 100 ms
  slower, one probe was handed 313 monitors a second by one `app` pod, 659 by
  three and 763 by six, with no busy answers; raising it to 20 added 7%. A
  probe alone may use every slot of a pod, and probes that compete share
  them fairly. Raise it only while `/metrics/probe-scheduling` shows requests
  waiting for a slot (`queueDepth` above 0) with `slotWaitP95Ms` above a
  second and PostgreSQL has room to spare, and raise
  `app.databaseMaxOpenConnections` with it: the slots come out of the queue
  jobs' share of the pod's pool.
- **Put monitors on the probes they need to check from, not on more probes
  to share the load.** Each due monitor goes to one replica of its probe
  however many replicas ask at once, so one probe with many replicas keeps up
  as well as many probes do. When a probe's monitors are late and no request
  waits for a slot, the probe is short: add replicas, or let KEDA scale it on
  its due monitors (`probes.one.keda.enabled`).
- **Test Monitor runs have a lane of their own**
  (`app.probeSchedulingMaxConcurrentMonitorTestRequests`, 2 by default): a
  test is handed to a probe within its ten-second tick, however busy the
  monitors are. Leave it as it is.

`/metrics/probe-scheduling`, on each `app` pod's port, adds up every `app`
pod's view over the last minute. Scale the `app` pods on it with KEDA, beside
CPU and memory:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

Probes keep their connections to the `app` pods open, and so does the
ingress, and Kubernetes sends each connection, not each request, to a pod. So
that the pods KEDA adds get probe requests, an `app` pod with probe requests
waiting for a slot answers a few of them a second with `Connection: close`
(at most one every 100 ms in each lane), and the next request on each of
those connections goes to whichever pod Kubernetes picks. With two pods
backed up and two added, the added pods ran most of their slots within 10
seconds and the queue on the others fell to about 1. Before, through the
ingress, they were sent under 1% of the requests for two minutes.
`reconnectsAskedPerMinute` counts those answers: a pod that asks some every
minute has had requests waiting for a slot all that time.

| Field | What it says | Act when |
| --- | --- | --- |
| `queueDepth` | Probe requests waiting for a slot now, on every `app` pod | It stays above 0: add `app` pods (the trigger above) |
| `slotWaitP95Ms` | How long requests waited for a slot, on the busiest pod | Above a second: add `app` pods |
| `refusalsPerMinute` | Probe requests answered busy | Above 0 for minutes: add `app` pods |
| `reconnectsAskedPerMinute` | Answers that asked a probe's connection to reconnect (`Connection: close`), so its next request can go to another `app` pod: a few a second on a pod with requests waiting for a slot | Above 0 for minutes: those pods have been backed up all that time; add `app` pods |
| `dispatchLagP95Seconds` | How late monitors were handed out, past when their interval made them due | Near the interval of your shortest monitors, with no requests waiting: add probe replicas |
| `monitorsLateByAnIntervalPerMinute` | Monitors handed out a whole interval or more late: checks that were skipped | Above 0: alert |
| `monitorTestWaitP95Seconds` | How long Test Monitor runs waited for a probe | Above 20 seconds: the probe is down or not asking |

With an OpenTelemetry exporter set, the same go out as OneUptime's own
metrics, per pod:

```text
probe.scheduling.waiting          requests waiting for a slot, by lane
probe.scheduling.running          requests running, by lane
probe.scheduling.slot_wait        how long each waited for its slot (ms)
probe.scheduling.refused.count    requests answered busy, by lane and reason
probe.scheduling.reconnect.count  answers that asked their connection to reconnect, by lane
probe.dispatch.lag                how late each monitor was handed out (ms)
probe.monitor_test.wait           how long each Test Monitor run waited (ms)
```
