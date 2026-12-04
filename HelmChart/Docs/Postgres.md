### Postgres Ops

To access postgres use port forwarding in kubernetes

```
kubectl port-forward --address 0.0.0.0 service/oneuptime-postgresql 5432:5432
```

then you should be able to access from the localhost and port 5432

You also need to read postgres password which is stored in kubenretes secrets. You can decode the password by using this command:

```
# Username for Postgres user is `postgres`
echo $(kubectl get secret --namespace "default" oneuptime-postgresql -o jsonpath="{.data.postgres-password}" | base64 -d)
```

Important: Please ignore % in the end of the password output.

```
# Username for Postgres user is `oneuptime`
echo $(kubectl get secret --namespace "default" oneuptime-postgresql -o jsonpath="{.data.password}" | base64 -d)
```

Important: Please ignore % in the end of the password output.

This will make the database accessible from the localhost:5432.

### Postgres Backup

Please fill the values in config.env file and run the following command to take the backup of the database.

```
bash ./backup.sh
```

### Postgres Restore

Please fill the values in config.env file and run the following command to restore the database.

```
bash ./restore.sh
```

### Create Read Only User in Postgres (This can be used for reporting purpose like Metabase)

```
CREATE ROLE readonlyuser WITH LOGIN PASSWORD '<password>'
GRANT pg_read_all_data TO readonlyuser;
```

### Increasing max_connections for postgres.

To see the current number of max_connections. You need to run the following command in psql.

```
SHOW max_connections;
```

To increase the max_connections, you need to run this sql command in psql.

```
ALTER SYSTEM SET max_connections = 1000;
```

Then you need to restart the postgres pod.

### Check used and free space in Postgres

```sql
SELECT
    datname AS database_name,
    pg_size_pretty(pg_database_size(datname)) AS used_space
FROM pg_database
ORDER BY pg_database_size(datname) DESC;
```

### Rotating the Postgres password

The app, worker, telemetry-writer, ingest and nginx pods get the Postgres
password from its Secret twice: as the environment variable `DATABASE_PASSWORD`, and as
a file mounted at `/etc/oneuptime/postgres/password`
(`DATABASE_PASSWORD_FILE`). An environment variable keeps the value the
container started with. The kubelet updates the file when the Secret changes,
usually within a minute or two, and OneUptime reads the file for every new
connection. So a rotation needs no restart:

1. Change the password on the database.
2. Update the Secret: `externalPostgres.existingSecret` (by hand, or through
   External Secrets or Vault), or the chart's own Secret with `helm upgrade`.
   CloudNativePG updates its superuser Secret itself.

Connections that are already open keep working, because Postgres does not end
a session when its role's password changes. Each pod replaces them with the
new password within 10 minutes (see
[Connection lifetime](#connection-lifetime)). The Enterprise Edition's backups
and restores read the file the same way: each connection they open, and each
`pg_dump` or `pg_restore` they start, uses the password the file holds then. Between the two steps, new
connections are refused. A rotation that keeps the old password valid until
the Secret holds the new one (for example AWS Secrets Manager's
alternating-users strategy) leaves no such gap.

nginx's readiness does not depend on Postgres. The ingress keeps serving the
TLS certificates it already has on disk while Postgres is down or refuses its
password. A new nginx pod becomes ready once it has copied the certificates
from Postgres, or after five minutes if it cannot.

The chart's PgBouncer (`pgbouncer.enabled`) reads the password once, when it
starts, and keeps checking clients against that one. Restart it after you
update the Secret:

```bash
kubectl rollout restart deployment/<release>-pgbouncer
```

### Operator-managed Postgres with CloudNativePG (optional)

By default OneUptime runs Postgres as a single-replica `StatefulSet` (no
replication, failover, or built-in backups). You can instead run Postgres under
the [CloudNativePG](https://cloudnative-pg.io) operator, which adds HA
(primary + hot standbys), automated failover, rolling minor upgrades, and
backup/PITR.

Enabling it is a single switch. The CloudNativePG operator is **bundled** as a
chart dependency and installed together with the release. The config lives in a
self-contained, top-level `postgresOperator` object (**not** nested under
`postgresql`); `cnpg` is nested so other operators can be added later:

```yaml
# values.yaml
postgresOperator:
  cnpg:
    enabled: true # turns on the operator + an operator-managed Cluster
    instances: 3 # 1 primary + 2 hot standbys (use 1 for single node)
    imageName: "ghcr.io/cloudnative-pg/postgresql:17.4" # pin a minor version
    database: oneuptimedb
```

On a new install, `highAvailability: true` does the same with `instances: 3`,
and runs ClickHouse on its operator too
([High availability](../Public/oneuptime/docs/databases.md#high-availability)).

When `postgresOperator.cnpg.enabled` is `true`:

- The built-in `StatefulSet`, its `Service`s and `ConfigMap`s are **not**
  rendered (regardless of `postgresql.enabled`; the operator path takes
  precedence), except while `postgresOperator.cnpg.migrateFrom` moves their
  data ([below](#migrating-existing-statefulset-data-into-cloudnativepg)).
- A CloudNativePG `Cluster` named `<release>-postgresql-cnpg` is created.
- The app connects as the `postgres` superuser to the read-write service
  `<release>-postgresql-cnpg-rw` on port `5432`, using the password in the
  `<release>-postgresql-cnpg-superuser` secret (auto-generated, or set
  `postgresOperator.cnpg.postgresPassword`). The password is preserved across
  upgrades.
- The object is self-contained — `database`, `persistence`, `resources`,
  `nodeSelector`, `tolerations` and CloudNativePG `parameters` all live under
  `postgresOperator.cnpg.*`. It does not read any `postgresql.*` values.

Read the superuser password:

```
echo $(kubectl get secret --namespace "default" oneuptime-postgresql-cnpg-superuser -o jsonpath="{.data.password}" | base64 -d)
```

> **Bundled-operator caveats.** The operator is cluster-scoped and owns the
> CloudNativePG CRDs. Do **not** enable the bundled operator in more than one
> OneUptime release in the same cluster (they would fight over the CRDs/RBAC).
> Because the CRDs are installed by the chart, `helm uninstall` can remove them
> and cascade-delete every CloudNativePG `Cluster` in the cluster — back up
> first. If you already run CloudNativePG cluster-wide, do not use the bundled
> mode.

#### First install with the operator enabled: one pass

Turn the operator on and install once:

```bash
helm upgrade --install oneuptime oneuptime/oneuptime -f values.yaml \
  --set postgresql.enabled=false \
  --set postgresOperator.cnpg.enabled=true
```

How, since it used to take a step by hand first: the CloudNativePG CRDs ship as
**templates** in the bundled subchart, not in a `crds/` directory, and Helm maps
every object of a release against the API server **before** it applies any. So
on a cluster without CloudNativePG, the chart's own `Cluster` cannot be mapped in
the install that brings its CRD, and that install used to abort with
`no matches for kind "Cluster" in version "postgresql.cnpg.io/v1"`. Now, in
exactly that install, the chart renders the `Cluster` (and its `ScheduledBackup`)
into a **post-install hook** instead of the release: a Job that applies them as
soon as the operator serves them and its admission webhook answers, which Helm
waits for and then deletes (`templates/postgresql-cnpg-cluster.yaml`). They carry
Helm's ownership label and annotations, so the next `helm upgrade` takes them
into the release like any other object.

What decides it, all three at once:

- `postgresOperator.cnpg.enabled: true`, which installs the bundled operator;
- the API server does not serve `postgresql.cnpg.io/v1` yet;
- Helm renders against the cluster (it can read `kube-system`). Under
  `helm template` (Argo CD, Flux's templating, a pipe into kubectl) nothing
  changes: the `Cluster` stays in the manifest, and those tools apply CRDs
  first themselves.

Helm waits for the Job for as long as `--timeout` allows, five minutes by
default. On a new cluster the Job waits for the operator's pod and for its own
image, which kubelet pulls after every other image of the install, so on a slow
network give the first install more time (`--timeout 15m`), above all with
`--atomic`. Without `--atomic`, a first install that timed out is finished by
running the same command again: the CRDs are served by then, so the `Cluster`
goes straight into the release.

The previous way still works: apply the CRDs yourself first, and the install
renders the `Cluster` in the release.

```bash
helm template oneuptime oneuptime/oneuptime --set postgresOperator.cnpg.enabled=true \
| python3 -c 'import sys,re; d=sys.stdin.read().split("\n---\n"); print("\n---\n".join(x for x in d if re.search(r"^kind: CustomResourceDefinition$",x,re.M) and "cnpg.io" in x))' \
| kubectl apply --server-side -f -

# Hand the CRDs to Helm so the install can adopt them (crds.create stays true).
for c in $(kubectl get crd -o name | grep '\.postgresql\.cnpg\.io' | sed 's#.*/##'); do
  kubectl label  crd "$c" app.kubernetes.io/managed-by=Helm --overwrite
  kubectl annotate crd "$c" \
    meta.helm.sh/release-name=oneuptime \
    meta.helm.sh/release-namespace=default --overwrite
done
```

The labelling step is only needed if you keep the default
`cloudnative-pg.crds.create: true` (Helm then manages CRD upgrades for you).
With `cloudnative-pg.crds.create: false`, Helm never templates or owns the
CRDs, and you apply CRD upgrades out of band yourself.

### Replication, failover, and scaling (CloudNativePG)

When `postgresOperator.cnpg.enabled` is set, replication and failover are managed
by the operator:

- **Replication** — `postgresOperator.cnpg.instances` is the total number of
  PostgreSQL pods. `instances: 3` = 1 primary + 2 streaming hot-standby replicas.
  Scaling is online: change `instances` and `helm upgrade`.
- **Automatic failover** — if the primary becomes unhealthy the operator promotes
  a replica and re-points the `-rw` service. No application change is needed.
- **Synchronous replication** — set `postgresOperator.cnpg.synchronousReplicas: N`
  for quorum-based synchronous commits (zero data loss). Keep
  `instances >= synchronousReplicas + 2` so a single standby outage does not block
  writes. The chart refuses `N` at or above `instances` (after the scale
  profile), and `helm upgrade` warns at `instances = N + 1`. Set
  `postgresOperator.cnpg.dataDurability: preferred` to keep taking writes while
  standbys are missing, on fewer copies, instead of waiting for them.
- **Read scaling** — send read-only/reporting traffic to the
  `<release>-postgresql-cnpg-ro` service (replicas only). The OneUptime app uses
  the `-rw` (primary) service.

Inspect cluster and replication status:

```
kubectl cnpg status <release>-postgresql-cnpg
# or, without the cnpg kubectl plugin:
kubectl get cluster <release>-postgresql-cnpg -o wide
```

**Sharding is not supported** by CloudNativePG or this chart. Scale via vertical
sizing, read replicas, connection pooling, and PostgreSQL table partitioning for
very large tables. Distributed sharding requires the Citus extension (or an
operator that wraps it) — a separate architecture, out of scope here.

### Backups (CloudNativePG volume snapshots)

Enable scheduled, online volume-snapshot backups — native to CloudNativePG, with
no object store or extra components:

```yaml
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *" # 6-field cron WITH seconds — 03:00 daily
      immediate: true
      volumeSnapshotClassName: "" # your CSI VolumeSnapshotClass (empty = default)
      online: true # hot snapshot, no downtime
```

This sets `spec.backup.volumeSnapshot` on the cluster and creates a
`ScheduledBackup` named `<release>-postgresql-cnpg-backup`. Requirements: a CSI
driver that supports `VolumeSnapshot`, and a `VolumeSnapshotClass` (set
`volumeSnapshotClassName`, or rely on the driver default). Volume snapshots do
**not** require WAL archiving / an object store.

On-demand backup (needs the `cnpg` kubectl plugin):

```
kubectl cnpg backup <release>-postgresql-cnpg
```

**Restore** is a brand-new cluster that bootstraps from a snapshot instead of
`initdb` (the same `bootstrap.recovery` mechanism shown below), optionally with a
`recoveryTarget` for point-in-time recovery.

**Retention caveat.** CloudNativePG does **not** auto-prune volume snapshots —
`spec.backup.retentionPolicy` applies only to object-store (Barman) backups and is
deprecated. With snapshots, old `Backup` / `VolumeSnapshot` objects accumulate
until deleted. Options: prune them with your own job/process, rely on your CSI
driver or cloud provider's snapshot lifecycle, or switch to object-store backups
(Barman Cloud Plugin) which support a recovery-window retention policy plus
continuous WAL archiving (full PITR).

### Migrating existing StatefulSet data into CloudNativePG

Turning on `postgresOperator.cnpg.enabled` bootstraps a **fresh, empty**
cluster — it does **not** copy data from the existing standalone `StatefulSet`
(different PVC ownership, a `pgdata` sub-directory layout, and a different runtime
UID mean there's no supported in-place PV hand-off). On an install whose data is
there, set `postgresOperator.cnpg.migrateFrom: standalone` with it: the first
upgrade installs the operator and keeps OneUptime on the `StatefulSet`, and the
second (`migrateStep: cutover`) copies the data into the new cluster with
`pg_dump`/`pg_restore`, checks the row counts, and switches OneUptime over. The
guide to that, and to moving the data by hand (operator-native logical import,
`pg_basebackup`, and manual `pg_dump`/`pg_restore`, plus quiescing,
verification, rollback, and cleanup), lives in its own doc:

➡️ **[Migrating PostgreSQL: Standalone → CloudNativePG Operator](./MigratePostgresStandaloneToOperator.md)**

### Connection pooling with PgBouncer (optional)

Every OneUptime process that talks to Postgres (the `app`, the `worker`, and the
`nginx`/ingress gateway) keeps its own node-postgres pool — up to
`DATABASE_MAX_OPEN_CONNECTIONS` (default **50**) server connections per pod. With
HPA/KEDA autoscaling, the fleet can open far more connections than Postgres's
`max_connections` (the chart default is **500**). On a **managed/external**
Postgres (RDS, Cloud SQL, Aurora, Neon, Azure) you usually cannot raise
`max_connections` without paying for a bigger instance — so a pooler is the
cleaner fix.

The chart ships an **opt-in PgBouncer** that is _orthogonal_ to the Postgres
backend: enable it and it fronts whichever backend is active — the built-in
`postgresql` StatefulSet, the `postgresOperator` CNPG cluster, **or**
`externalPostgres`. The `app`/`worker`/`nginx` pods then connect to the pooler
instead of directly to the database.

```yaml
pgbouncer:
  enabled: true
  poolMode: transaction # default; multiplexes idle clients → fewer backend connections
  defaultPoolSize: 400 # max in-flight transactions to the backend (< max_connections)
  maxDbConnections: 450 # hard ceiling on total backend connections
```

For a **managed Postgres**, point the chart's `externalPostgres.host`/`.port` at
the database as usual and turn the pooler on. If your provider already offers a
managed pooled endpoint (RDS Proxy, Neon `-pooler`, Supabase Supavisor), you can
instead just point `externalPostgres.host` at that endpoint and leave
`pgbouncer.enabled: false`.

**TLS.** When fronting an `externalPostgres` with `ssl.enabled: true`, the
app→pooler hop is in-cluster plaintext and PgBouncer originates TLS to the
backend (`server_tls_sslmode` defaults to `require`, verifying against
`externalPostgres.ssl.ca` when provided). Override with `pgbouncer.serverTls.sslmode`.

**Sizing.** In the default **transaction** mode, idle client connections hold no
backend connection, so the pooler reduces the connection count on its own — just
keep `defaultPoolSize` at/below your backend headroom; you do **not** need to
shrink the per-pod pools. In **session** mode, each client connection pins a
backend connection for its whole session, so to actually _reduce_ backend
connections you must also lower the per-pod pool. Set it globally with
`deployment.databaseMaxOpenConnections`, or per service with
`app.databaseMaxOpenConnections` / `worker.databaseMaxOpenConnections` /
`nginx.databaseMaxOpenConnections` (a service value overrides the global;
unset = the app's built-in default of 50). The `worker` is usually the one to
lower, since it fans out widest under KEDA.

```yaml
deployment:
  databaseMaxOpenConnections: 20 # global default for app/worker/nginx pods
worker:
  databaseMaxOpenConnections: 10 # worker fans out widest — keep its pool small
```

### How a pod shares its connections

A pod's pool is first come, first served, and an `app` pod running the queue
workers (the default, `worker.enabled: false`) used to let up to
`TELEMETRY_CONCURRENCY` + `WORKER_CONCURRENCY` jobs (200) and every probe
worker's scheduling requests fill it: when the database slowed down, a sign-in
queued behind them until `DATABASE_CONNECTION_TIMEOUT_MS` ran out. Background
work now gets bounded shares of the pool, and requests always have the rest:

| Work | Bound in each pod | Default (pool of 50) | Setting |
| --- | --- | --- | --- |
| Probe scheduling: every request a probe makes for work (`/monitor/list`, `/probe/network-device/list`, discovery scans, device diagnostics, packet captures, VMware and OpenStack collections and checks, Data Security and Data Observability), and the pending counts | Requests running at once (about one connection each), shared fairly among the probes asking: a probe alone may use them all | 10 (a fifth of the pool) | `PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) |
| Test Monitor runs handed to probes (`/monitor-test/list`), in a lane of their own, so they never wait behind the monitors | Requests running at once | 2 (1 on a pool of fewer than 30) | `PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS` (`app.probeSchedulingMaxConcurrentMonitorTestRequests`) |
| Queue jobs, in a pod that also serves requests | Connections held at once | 28 (the pool less a fifth kept for requests and less probe scheduling's two lanes) | `DATABASE_MAX_QUEUE_JOB_CONNECTIONS` (`app.databaseMaxQueueJobConnections`) |
| Requests | Always at least what the others leave | 10, plus whatever the others are not using | - |

Probe scheduling past its bound waits up to 5 seconds without a connection,
in its lane's queue, then is answered busy: a probe that reads a 429 from
that request (it declares
`retryWhenBusy` for the monitor, monitor test and network device lists, and
`retryAllWorkWhenBusy` for the rest) gets one, with `Retry-After: 10`; an
older probe gets an empty batch. Both ask again later, and lose nothing:
nothing was claimed, so it stays due. A packet capture list is answered with
the captures to stop, and the probe's running captures still count as heard
from. What probes report back - results, collections, captures - is never
held to the bound. A pending count the server cannot make in time is
the last count made for that probe in the last 15 minutes, never 0, so KEDA
does not scale probes down for a busy server. A queue job past its bound waits
without a connection, in arrival order, and fails after
`DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS` (30 seconds by default; set it
through `extraEnv`) as a checkout from a full pool does. That is longer than
a request waits for a connection (`DATABASE_CONNECTION_TIMEOUT_MS`, 5
seconds): a pod runs far more jobs at once than it has connections for them,
365 job slots for 28 connections by default, and a slow database makes them
wait their turn rather than fail. Held to 5 seconds, 17% of a burst of 1,000
jobs failed while queries took half a second, and 59% while they took a
second.

How full the probe scheduling lanes are, on every `app` pod together - the
requests waiting for a slot, how long they waited, how many were answered
busy, how late monitors were handed out and how long Test Monitor runs
waited - is at `/metrics/probe-scheduling` on the app's port: see "Running
many monitors" in
[the production checklist](../Public/oneuptime/docs/production-checklist.md#running-many-monitors).

Worker pods (`worker.enabled: true`) set `RECEIVES_INGRESS_TRAFFIC=false`:
they serve no requests and no probes, so their jobs keep the whole pool, and
wait as long for it. That
split is the answer for a large install; the shares are what keep a single
`app` deployment usable when its database is slow.

**Troubleshooting — "unsupported startup parameter".** If the app logs
`Postgres Database Connection Failed` / `error: unsupported startup parameter:
statement_timeout` and PgBouncer logs `closing because: unsupported startup
parameter`, the driver is sending a libpq startup parameter PgBouncer isn't
told to accept. node-postgres sends `statement_timeout` and
`idle_in_transaction_session_timeout`; both must be in
`pgbouncer.ignoreStartupParameters` (they are by default). PgBouncer accepts and
_ignores_ them (does not forward them to the backend), so the backend applies no
`statement_timeout` to the app's statements unless one is set there (see
[Statement timeout behind the pooler](#statement-timeout-behind-the-pooler)).

**Pool mode and migrations.** Runtime traffic uses no session-level Postgres
features, so either pool mode is safe for it. The migrations do use one. With
`migrate.enabled: true` (the default) that does not matter: the migrate Job
connects to Postgres directly, and the runtime pods apply no migrations. With
`migrate.enabled: false` every replica applies them when it starts, through
the pooler, and replicas that start together take turns: the schema
migrations, the startup migrations and the data migrations each hold a
**session-level** Postgres advisory lock. Transaction pooling runs a client's
statements on different backends, where such a lock does not hold, so the
chart refuses `migrate.enabled: false` unless `pgbouncer.poolMode: session`.
Data migrations are still written to be safe to run twice: one that fails
partway runs again from the start.

#### Statement timeout behind the pooler

When the app stops waiting for a statement (`DATABASE_QUERY_TIMEOUT_MS`, 35
seconds by default) it cancels it on the database - the cancel request `psql`
sends on Ctrl-C, which PgBouncer passes on to the server connection the
statement runs on - and closes the connection the statement ran on instead of
handing it to another request. A transaction the statement was part of is
rolled back with that connection, so a write the app reported as failed is never
committed later by the next request to borrow the connection. The app waits up
to 5 more seconds for the database to answer the cancel; that answer (the
statement was cancelled) tells it nothing was written.

A cancel cannot reach the database once the connection to it is gone - a
network partition, a pooler restarting. Only the backend's `statement_timeout`
(`DATABASE_STATEMENT_TIMEOUT_MS`, 30 seconds by default) ends such a statement,
and the app relies on it then: a change to who can sign in with SSO whose write
got no answer holds back every other such change until the statement timeout
would have cancelled it (and 10 seconds more), then lets them go on. Behind
PgBouncer - the chart's, or a managed pooled endpoint that drops startup
parameters too - set the timeout on the role the app connects as, to the value
of `DATABASE_STATEMENT_TIMEOUT_MS`:

```sql
-- The role and database the app connects with: postgres and oneuptimedb for
-- the chart's own Postgres, your own for an externalPostgres.
ALTER ROLE "postgres" IN DATABASE "oneuptimedb" SET statement_timeout = '30s';
```

New backend connections pick it up; PgBouncer opens them as it needs them, or
restart PgBouncer to start over. A connection that sends its own
`statement_timeout` keeps it: the migration Job connects directly and sends the
app's, so the role's setting changes nothing for it. A `psql` session for long
manual work under that role can lift it with `SET statement_timeout = 0`.

#### Statements queued in the pooler

PgBouncer cannot cancel a statement still waiting in its own queue for a free
server connection: it drops a cancel for it, and the statement runs once a
connection comes free - however long after the app stopped waiting for it. So
the chart's PgBouncer gives up on a queued statement before the app does:
`pgbouncer.queryWaitTimeoutSeconds` (PgBouncer's `query_wait_timeout`, 30
seconds by default, below the app's 35) answers it with `query_wait_timeout`,
and it never runs. PgBouncer's own default is 120 seconds. If you raise
`DATABASE_QUERY_TIMEOUT_MS`, you may raise this with it - keep it a few seconds
below; `0` lets a statement wait for ever. With your own PgBouncer, or a managed
pooled endpoint, set its `query_wait_timeout` the same way.

```yaml
pgbouncer:
  enabled: true
  queryWaitTimeoutSeconds: 30 # below DATABASE_QUERY_TIMEOUT_MS (35 s by default)
```

#### Connection lifetime

Every pod replaces each of its Postgres connections once it is 10 minutes old
(`DATABASE_CONNECTION_MAX_LIFETIME_MS`, `600000` by default; `0` keeps them):
right away when the connection is idle, otherwise as soon as the statement or
transaction using it is done - never in the middle of one. Without it, the
connections a busy pod opens at boot stay open for as long as the pod runs. A
PgBouncer or Postgres replica added later then only ever gets the connections
opened after it came up, and the Kubernetes agent's eBPF instrumentation - which
ties a query to the request that ran it through the connection, and learns a
connection only when it sees it opened - cannot place the queries of a pod that
started before the agent attached to it, or that was running when the agent
restarted. Replacing a connection costs one new connection, once per
connection every 10 minutes.

#### JIT compiling behind the pooler

Postgres compiles a statement to machine code once its estimated cost passes
`jit_above_cost`, and the reads behind incident and alert rules pass it even on
empty tables: on Postgres 15 each spent 170-270 ms compiling, against 4 ms to
plan and run it, and seven run for every incident or alert created. Creating
incidents and alerts kept 3.7 to 4.8 cores of Postgres busy with JIT on, and
0.7 to 0.8 with it off. So the app turns JIT off on its own connections, with
`jit=off` in the startup parameter that carries `idle_session_timeout`.
PgBouncer drops that parameter, so the chart's own Postgres has `jit = off` in
its configuration too (`postgresql.primary.configuration`,
`postgresOperator.cnpg.parameters`). For an `externalPostgres` behind
PgBouncer or a managed pooled endpoint, set it on the database:

```sql
ALTER DATABASE "oneuptimedb" SET jit = off;
```

### Transaction mode (real connection reduction)

Session mode caps and reuses connections but does **not** multiplex idle ones —
each open client connection still pins a backend connection. **Transaction mode**
returns a backend connection to the pool after every transaction, so thousands of
mostly-idle client connections share a small set of backend connections. That's
the mode to use when you actually want to _reduce_ the connection count Postgres
holds.

Transaction mode is safe here **once migrations no longer run on the pooled
runtime pods** — which is already the default, because `migrate.enabled` is
`true`. So enabling transaction mode is just one change:

```yaml
pgbouncer:
  enabled: true
  poolMode: transaction
# migrate.enabled is true by default — schema + data migrations run in a
# dedicated one-shot Job, not on the pooled runtime pods.
```

With `migrate.enabled: true` (the default), the app/worker/nginx pods are gated
off (`RUN_DATABASE_MIGRATIONS_ON_BOOT=false`) and a Job (`packages/App/Migrate.ts`) runs
migrations once, connecting **directly** to the backend (bypassing PgBouncer).
Migrations therefore run exactly once per release, on an unpooled connection.

Notes on the migration Job:

- **Deploys do not block by default** (`migrate.hook: false`): the migration Job
  runs as a regular async Job for both install and upgrade, so `helm` returns
  immediately and pods roll while migrations run in the background.
- **New pods wait for the schema migrations their code needs.** A runtime pod
  does not start on a schema older than its code: `PostgresDatabase.connect()`
  reads which of the code's migrations the database has not recorded, and
  waits until the Job has applied them before the rest of its boot (see
  [New pods and pending schema migrations](#new-pods-and-pending-schema-migrations)).
  The pod is not ready meanwhile, so the old pods keep serving, and it carries
  on within five seconds of the last one committing. (In 14.0.13 the new worker
  pods started on the old schema: every monitor query selected
  `Monitor."isArchived"` before `AddArchiveToMoreResources` had added it, and no
  monitor was processed until it had.) Keep migrations _backward-compatible_ all
  the same (the expand/contract pattern): the **old** pods serve on the **new**
  schema until they are replaced.
- **Fresh installs with `migrate.hook: false`:** the pods likewise wait for the
  Job to create the schema, instead of crash-looping on an empty database.
  While the database itself is still starting, each app, worker,
  telemetry-writer and ingest pod waits for it, and for Valkey and ClickHouse,
  in its own process, for as long as they take, instead of restarting. It is
  live meanwhile and not ready, and its log says each round which one it waits
  for, why, and what to check. The nginx pod's certificate sidecar connects
  until the database answers, and nginx serves meanwhile. Set
  `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `extraEnv` to make a pod exit after that
  many milliseconds instead. The Job's own init container waits for the
  database first, for as long as it takes, so a slow first-time cluster
  bootstrap may need a longer `helm upgrade --install --timeout`.
- Finished async Jobs auto-clean after `migrate.ttlSecondsAfterFinished` (default
  1 day).
- Alternatively, run migrations as a **separate step** before the deploy (e.g.
  `helm template` the Job and `kubectl apply` it, or a CI stage) and keep the
  app deploy itself migration-free.
- Set `migrate.enabled: false` to restore the legacy "every pod migrates on
  boot" model, the same path docker-compose uses. Replicas that boot together
  take turns: the schema step, the startup migrations and the data migrations
  each hold a Postgres advisory lock (`Postgres/SchemaMigrationRunnerLock.ts`,
  `Workers/Utils/StartupMigration.ts`, `Workers/Utils/DataMigration.ts`). A
  replica that finds the schema step's lock held logs "Waiting for another
  OneUptime process to finish the schema migrations" every 30 seconds, for at
  most 15 minutes, then applies whatever is still pending, usually nothing.
  The lock is a session's, so behind PgBouncer this needs
  `pgbouncer.poolMode: session`: the chart refuses transaction mode with it.
  What the Job adds is one runner per release, with its DDL off the pooled
  runtime connections.
- Through the pooler the server-side `statement_timeout` GUC is dropped (as in
  session mode); the app's client-side `query_timeout` still applies, and the
  app cancels a statement it stops waiting for - but a cancel cannot reach a
  database it lost the connection to. Set `statement_timeout` on the app's
  database role (see
  [Statement timeout behind the pooler](#statement-timeout-behind-the-pooler)).

### New pods and pending schema migrations

With the migrate Job owning migrations, a runtime pod (app, worker,
telemetry-writer, nginx) waits at boot for the schema migrations its code
needs; see the notes above for why. Its log says so once a minute, whatever
`logLevel` is, with the migrations it waits for.

#### How long a new pod waits

`migrate.runtimeWaitTimeoutSeconds` (default `900`, rendered as
`DATABASE_MIGRATION_WAIT_TIMEOUT_MS`). When it runs out, the pod exits with an
error naming the migrations still missing, is restarted, and waits again: it
never serves on the older schema. Look at the migrate Job then
(`kubectl logs job/<release>-migrate-<revision>`), which has failed or is still
retrying a migration that cannot get its locks. The chart's diagnostic
script, `./diagnose.sh`, says which: a migrate Job that failed, or has run for
more than 15 minutes, with its log's last lines, and each Deployment whose new
pods wait, with the images of its new and old ReplicaSets.

Once the schema is there, the pod also waits, within what is left of that
time, for the ClickHouse schema of its release, which the migrate Job syncs
right after the schema migrations: while the Job's run of its release (on the
Admin Dashboard's **OneUptime Health > Migrations** page) has not got past
that step, and its heartbeat is less than two minutes old. When the time runs
out, it starts anyway and says so: until the sync is through, what the release
adds to ClickHouse, such as a table or a column, fails, and the Migrations
page lists what the sync could not do.

A waiting pod has not started, so its startup probe fails until the wait ends,
and Kubernetes runs no liveness or readiness probe before the startup probe
passes. The startup probe kills the pod after about `startupProbe.periodSeconds
x (startupProbe.failureThreshold - 1)`, 17 minutes by default. Keep the wait
below that, with room for the rest of the boot, so a pod gives up by itself
with that error instead of being killed and backed off; the install notes warn
when it is not. With `startupProbe.enabled: false` the liveness probe kills a
waiting pod after about two minutes. `0` turns the wait off: pods start on the
schema as found, as they did before.

#### What the wait costs during an upgrade

- **Capacity.** A rolling update replaces old pods as new ones become ready,
  but removes up to `maxUnavailable` of them (25% of the replicas, rounded
  down) straight away. While the migrations run, that share of capacity is
  gone. Set `deployment.updateStrategy.rollingUpdate.maxUnavailable: 0` to keep
  every old pod until its replacement is ready.
- **Progress deadline.** A rollout whose pods wait longer than
  `progressDeadlineSeconds` (10 minutes) is marked `ProgressDeadlineExceeded`:
  `kubectl rollout status` fails and Argo CD shows the application Degraded,
  though the rollout carries on once the migrations are in.
- **`helm upgrade --wait` / `--atomic`** wait for the new pods to be ready, so
  they now last until the schema migrations are applied: size `--timeout` for
  them. `--wait` does not wait for the Job itself (data migrations included)
  unless you add `--wait-for-jobs`. An `--atomic` deploy that runs out of time
  rolls back, and deletes the migrate Job mid-run.

#### Why `migrate.hook` stays `false` by default

`migrate.hook: true` runs the Job as a Helm hook (`post-install` on install,
`pre-upgrade` on upgrade): `helm upgrade` applies every migration before it
touches a Deployment. It complements the wait, but it is not the default:

- It blocks the whole deploy on the whole Job, data migrations included (they
  can be long backfills), within Helm's `--timeout` of 5 minutes by default.
  One schema migration alone may retry its locks for 10 minutes, as in
  14.0.13. A Job that outlasts the timeout fails the release, so turning it on
  for every existing install would turn routine upgrades into failed ones.
- It does not cover what the wait covers. A `post-install` hook runs after the
  release's pods exist, so a fresh install is not protected. Argo CD renders the
  chart with `helm template`, where every sync is an install, so the Job is
  always a `post-install` hook there, which Argo CD runs as a PostSync hook,
  after the new pods are Healthy. `helm upgrade --no-hooks`, or a rollout
  started by anything other than Helm, skips it.
- With the wait, the async Job gives the same guarantee (no pod serves on an
  older schema) and the new pods are scheduled, pull their image and boot while
  it migrates, so the rollout finishes sooner.

What the hook buys: no old pod is replaced until the migrations have succeeded,
so there is no capacity dip and no progress deadline to watch, and a failed
migration fails the deploy before any pod rolls. Choose it, with a `--timeout`
sized for your migrations, if that matters more to you than a non-blocking
deploy.

Because a `post-install` hook runs only after the release's pods exist (and,
under `helm install --wait` or Argo CD, only once they are ready), pods that
waited for it would wait for each other. So with `migrate.hook: true` the pods
of an install do not wait (`DATABASE_MIGRATION_WAIT_TIMEOUT_MS=0`); the pods of
a Helm upgrade keep the wait, which finds the `pre-upgrade` hook's work done.

### Run the migrations again

The migrate Job runs the migrations once for each `helm upgrade`, and the
runtime pods skip them (`RUN_DATABASE_MIGRATIONS_ON_BOOT=false`), so
restarting a pod does not run a failed or unfinished migration again. A data
migration that fails does not stop the new pods, which wait for the schema
migrations only: they serve, and the **OneUptime Health** page of the Admin
Dashboard (and `./diagnose.sh`) names the migration, its error and these
commands, with your release and namespace. Read the Job's log, fix what it
names, then delete the Job and upgrade the release again with the values and
the chart version it runs:

```bash
kubectl logs -n <namespace> -l app=<release>-migrate --prefix --tail=-1
kubectl delete job -n <namespace> -l app=<release>-migrate
helm upgrade <release> oneuptime/oneuptime -n <namespace> --version <chart version> --reset-then-reuse-values
```

`helm list -n <namespace>` shows the release and its chart, such as
`oneuptime-18.4.0` for version `18.4.0`. Deleting the Job first is what makes
this work with `migrate.gitopsSafeNaming`, whose Job keeps its name until the
image or the chart version changes: Helm creates the missing Job again. Under
Argo CD, delete the Job and sync. With `migrate.enabled: false` the pods run
the migrations as they start: restart them instead
(`kubectl rollout restart deployment -n <namespace> <release>-app`).

### Schema migrations and busy tables

A schema migration needs strong table locks (`ALTER TABLE` takes `ACCESS
EXCLUSIVE`), and Postgres grants locks in queue order: a DDL statement waiting
for one long transaction blocks every query that arrives on that table after
it, plain `SELECT`s included. 14.0.13's `ALTER TABLE "Monitor"` did exactly
that, and monitors stopped being processed while it waited.

The migration Job (and any process with `RUN_DATABASE_MIGRATIONS_ON_BOOT`
left on) therefore runs schema migrations on a connection of their own where
a statement waits at most `DATABASE_MIGRATION_LOCK_TIMEOUT_MS` for a lock. A
migration that runs out is rolled back - releasing everything it held - and
retried, backing off from one second to thirty, until it gets through or
`DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS` passes for that migration; then the
Job fails, and its log names the oldest open transactions in the database and
the tables they hold, which is usually the culprit (a report, a backup, a
session left idle in a transaction). Meanwhile its log says, whatever
`logLevel` is, each migration as it starts and is done, and every 30 seconds
while one runs longer, whether it is waiting for a lock: with
`DATABASE_MIGRATION_LOCK_TIMEOUT_MS` at `0`, which session holds it.

| Variable | Default | |
| --- | --- | --- |
| `DATABASE_MIGRATION_LOCK_TIMEOUT_MS` | `2000` | Longest lock wait of one migration statement. Keep it below `DATABASE_LOCK_TIMEOUT_MS` (3000), so app queries queued behind a migration are delayed, not failed. `0` waits without limit (the old behaviour). |
| `DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS` | `600000` | How long one migration keeps being retried. `0` never retries. |

Set them for the Job alone with `migrate.extraEnv`. Data migrations still run
on the app's own pool, as before.

Bounding the wait does not bound how long a migration *holds* a lock once it
has it. Index builds and foreign keys on tables that already hold data are
therefore written with `OnlineDdl` (`CREATE INDEX CONCURRENTLY`, and `NOT
VALID` followed by `VALIDATE CONSTRAINT`), which do not block reads or writes;
see `packages/Common/Server/Infrastructure/Postgres/OnlineDdl.ts`.
