# Troubleshooting

When OneUptime is unhealthy or slow on Kubernetes, start with `helm test` or
the diagnostic script below. Both print what OneUptime says is wrong with
itself, each with its fix. The
[OneUptime Health guide](https://oneuptime.com/docs/self-hosted/oneuptime-health)
explains every finding, with the commands that confirm and fix it on
Kubernetes, and the Troubleshooting section of the
[Kubernetes guide](https://oneuptime.com/docs/installation/kubernetes#troubleshooting)
covers pods that are not ready, a failed migrate Job, the address and its
certificate, a full volume and background jobs.

## First, run helm test

```console
helm test <release> --namespace <namespace> --logs
```

It starts a pod in the release's namespace that asks OneUptime what is wrong
with itself, the same checks as the script below: PostgreSQL, ClickHouse and
Valkey answer, the migrations, the queues, the disks. It prints each finding
with its fix, then checks that the chart's ingress gateway serves OneUptime
for your `host`. It asks from inside the cluster, so it needs no `kubectl
exec` permission, and it fails on anything to fix. The server's setup steps
still open, such as email and HTTPS, are listed and do not fail it. So are
OneUptime's checks that could not run, such as one whose database took too
long to answer: while one could not run, it says how many found nothing
instead of that they pass. A test that passes looks like:

```console
Checking OneUptime from inside the cluster: release my-oneuptime, namespace oneuptime.
  ✓ OneUptime's own checks pass: PostgreSQL, ClickHouse and Valkey answer, the migrations are applied and the queues are moving.
  ✓ OneUptime 18.4.0 answers.
  ! Still to set up on this server: Email, HTTPS. These do not fail helm test.
      Fix: Finish them on the Server Setup page: http://localhost/admin/setup
  ✓ The ingress gateway my-oneuptime-nginx serves OneUptime for localhost.

OneUptime passed helm test.
```

A test that finds a problem ends, as the install notes do, with the commands
that download [the diagnostic script](#run-it) from your OneUptime, which
serves the one of its own release, and run it against your release.

It does not ask the address people open, because many load balancers do not
answer a request from inside their own cluster. To have it ask anyway, set
`testHook.external: true`; that result is labelled as an external check. Argo
CD does not run `helm test`.

## The scheduled doctor

OneUptime checks itself, but it cannot see one of its own pods that keeps
crashing, waits for a node, cannot pull its image or never gets ready, nor an
upgrade whose rollout or migrate Job stalled while the old pods keep serving.
The chart's doctor CronJob (`<release>-doctor`) looks every 15 minutes: it
runs the diagnostic script below with `--scheduled`, and tells OneUptime what
it found. **Admin > OneUptime Health** lists it under "Seen from the cluster",
with when the last report came, and master admins are told of a new finding
to fix once, not at every report. Under it is each check the doctor could not
make, with why and what to do. When no report has come for twice the schedule,
OneUptime Health says so.

Its Role reads the pods, events, Jobs, Deployments, ReplicaSets,
PersistentVolumeClaims and HorizontalPodAutoscalers of the release's
namespace, and nothing else: no Secret, no `exec`, no pod log, and nothing it
may change. So it leaves out what needs those (the databases, how full their
volumes are, the logs), which OneUptime checks itself, and no finding it
reports quotes what a container wrote.

A run that could not do its work ends as `Failed`, and its log says why. When
the doctor could not ask Kubernetes about OneUptime's pods, it checked nothing,
and OneUptime Health lists that under "Seen from the cluster" as something to
fix: its pod needs a way to the Kubernetes API server, which a NetworkPolicy or
a service mesh may block, and its ServiceAccount, Role and RoleBinding, which
`helm upgrade` puts back. When OneUptime did not answer, nobody could be told,
so only the Job shows it. While OneUptime is being installed or upgraded, a run
that finds it not ready yet ends without an error, and the next run checks
again; an upgrade that stands still for ten minutes is a failure once more. A
failed Job goes by itself a day later.

```yaml
doctor:
  schedule:
    enabled: true      # false: no CronJob, Role or ServiceAccount
    everyMinutes: 15   # 5, 10, 15, 30 or 60
```

Turned off, OneUptime Health says its reports stopped, and stops waiting for
them 7 days after the last one. To see its last run, and what it said:

```console
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor --namespace <namespace>
kubectl logs job/<job> --namespace <namespace>
```

## Read every pod's warnings and errors

In the Admin Dashboard, **OneUptime Health > Diagnostic Logs** lists the
warnings and errors of the last day of every OneUptime pod: the app, the
workers, ingest, the telemetry writers, the status pages, the global probes
and the global Runner. Each line names the pod that wrote it, the reference
of the request it was written in, and its stack. Filter them by level,
process, pod and time, or search for the reference an error message shows: a
master admin's error message has **Open the matching log lines**, which opens
the page on that search. The lines are kept in Valkey for a day, so they
survive a pod's restart; lines below WARN are kept only while a service's log
level is raised there. When Valkey cannot be read, the page shows only the
recent lines of the app pod that answered, and says so. `kubectl logs` still
has every line a container printed.

## The diagnostic script

If your OneUptime deployment is slow or unhealthy, run the bundled diagnostic
script. It inspects pods, databases (PostgreSQL, ClickHouse, Valkey), storage,
logs, autoscaling, and the ingress, then prints a ranked list of findings with
concrete action steps.

It reads every container of every pod in OneUptime's namespace, init
containers included. A container that cannot start is a finding that says
why: for one in a crash loop, how its last run ended and the first error line
of that run's log, with the log's last lines under it (what
`kubectl logs --previous` shows); for the others, the image it cannot pull or
the Secret it lacks. So are a container OOM-killed in the last day, a pod
Running but not Ready for more than five minutes (with its readiness probe's
last failure), evicted pods, volumes that would not mount, a
PersistentVolumeClaim stuck in Pending, and a node that runs OneUptime's pods
and is NotReady or short of memory or disk. The checks it runs inside a pod
run in a Ready replica when there is one.

It says when an upgrade is stuck. With the chart's default
`migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies
the new release's migrations in the background, and the new pods wait for
them, not ready, while the old pods keep serving. A migrate Job that failed is
critical, with the last 30 lines of its log and how to run it again; one that
has run for more than 15 minutes, or tries again after a pod of it failed, is
a warning. When it refused the upgrade as it skips a major version, its
finding names the major versions to take in turn instead: run again, the same
upgrade is refused again. A Deployment whose new pods have not been Ready for
more than five minutes is a finding that names the images of its new and old
ReplicaSets, and quotes what a new pod says it waits for. Kubernetes deletes
the migrate Job and its log a day after it finishes; OneUptime keeps the
migration that failed and its error, and says so among its own findings below,
asked of a pod of the release that still serves.

It lists the image each of OneUptime's pods runs, by digest, and warns when
the pods of one of OneUptime's images (app, probe, runner, nginx) do not all
run one build of it, naming the pods on each. A rollout that did not finish,
or a moving tag such as `image.tag: release` with `pullPolicy: Always`, pulled
again when one pod restarted, leaves pods on different releases side by side.
A pod being replaced or still starting is not counted, nor is a Job's, such as
the migrate Job's; the pods of a Deployment that is rolling out are left to the
upgrade check above, which names its old and new images. With `helm` installed,
it also prints the chart the release runs, with OneUptime's release, the
revision and its status (`helm list`).

It also prints what OneUptime says is wrong with itself, asked from inside the
app pod: PostgreSQL, ClickHouse and Valkey answer, the migrations, ClickHouse's
disks, the queues, telemetry it accepted and then lost and the times it was not
receiving in the last day, telemetry it refuses now because too much waits in
its queue, whether the clocks of PostgreSQL, ClickHouse and Valkey agree with
its own, the version, and the server's setup steps such as email and probes. These are the same findings `npm run doctor` prints on Docker Compose
and the Admin Dashboard shows at the top of **OneUptime Health**. A check
OneUptime could not run, such as a query that ran out of time or a ClickHouse
replica that did not answer, is named with why and never counted as passing:
the line that says the datastores answer is printed only when every check ran.
Each check gets a few seconds, so OneUptime answers within about 10: a
datastore that takes connections but does not answer in time is named as too
slow. When the app does not answer within 20 seconds, as when a datastore
hangs, the script says so and goes on, and it stops its `kubectl exec` into the
app pod after 30.

OneUptime's background jobs check them every 5 minutes and keep what they
find for 90 days. **OneUptime Health > History** in the Admin Dashboard shows
the last 30 days: when each problem began, when it cleared, and each day's
share of checks that found nothing to fix. If the last check is more than 15
minutes old, the page says so: check that the app pods, or the worker pods if
you run them apart, are running. The script always checks right away.

The History also shows what changed on the server: each pod that started,
with the version it runs, each version change, each save of the server
settings and each migration run. A save is kept with the names of the
settings it changed and who saved them, never their values. A problem that
began within 2 hours after an upgrade, a settings change or a migration run
is shown with it, on the History and at the top of **OneUptime Health**.

Before those, it prints what the chart found wrong with your values when it
last rendered them: the warnings `helm install` and `helm upgrade` print at the
end of their output (ACTION REQUIRED, WARNING, IGNORED VALUES, DEPRECATED and
the notes worth a look), which scroll away in a CI log and which Argo CD never
shows. The chart renders them into the ConfigMap `<release>-chart-findings`,
which the script reads with `kubectl` alone, so it prints them when no app pod
runs too. The app reads the same ConfigMap, and **OneUptime Health** lists each
of them with its fix. `kubectl get configmap <release>-chart-findings -o yaml`
shows them too.

When `encryptionSecret` is not the key the database was encrypted with - after
a reinstall that made a new `<release>-secrets` Secret, for example - the app,
the workers and the migrate Job stop at start, so nothing is written with the
wrong key. The script finds the reason in their logs and says which value to
set back. To start them with the key they have anyway, set
`ALLOW_ENCRYPTION_SECRET_MISMATCH` to `"true"` in the chart's `extraEnv`; see
[Secrets](https://oneuptime.com/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database).

A values file copied from the chart before 18.1.0 holds
`telemetryWaitForAsyncInsert: false`, the chart's default then: OneUptime
acknowledges telemetry, audit log entries and metrics before ClickHouse has
stored them, so a write ClickHouse refuses is lost. The script reads the
setting from the environment of OneUptime's pods and warns, when OneUptime's
own checks cannot run too. Set it to `true`, or remove it, and run
`helm upgrade`; see
[Settings whose default changed](https://oneuptime.com/docs/installation/upgrading#settings-whose-default-changed).

Then it checks the address people open, the `host` in your values, as the
doctor does on Docker Compose:

- From inside the cluster: whether `host` resolves, the certificate it
  presents (who issued it, which names it covers, until when, and whether it
  is trusted), and whether a request to it reaches this OneUptime rather than
  another server or a default backend. If the ingress or load balancer in
  front of OneUptime changes the host name or drops `X-Forwarded-Proto`, it
  says so.
- From the computer you run it on, with `curl` when it is installed: whether a
  browser there would reach it and accept its certificate.

Every request gives up within seconds, and each problem comes with its fix,
such as `kubectl describe certificate -A` when cert-manager did not issue or
renew the certificate.

The script is **read-only** — it only runs `SELECT` queries and
`kubectl get/logs/exec` commands. It does not modify any cluster state.

## Pods that wait for PostgreSQL, Valkey or ClickHouse

As it starts, each app, worker, critical-worker, telemetry-writer and ingest
pod waits for PostgreSQL until it answers, so Kubernetes does not restart it:
`/status/live` answers, and `/status/ready` answers 503 with why it waits.

Checks, incidents and on-call paging need no other database, so the pod starts
without Valkey when it has not answered after 5 seconds, and without ClickHouse:
`/status/ready` answers 200 and names the one that is away. The pod uses it as
soon as it answers, without a restart.

The log says the same of each of the three every time the pod tries again,
after 5, 10 and 20 seconds, then every 30 seconds:

```text
Waiting for Valkey at oneuptime-valkey.oneuptime.svc.cluster.local:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

`diagnose.sh` prints that cause and what to check. To read it yourself:

```console
kubectl logs deployment/<release>-app -n <namespace> | grep "Waiting for"
```

Fix what the line names in your values, then run `helm upgrade`. To have a pod
exit when PostgreSQL has not answered after a time, set
`DATASTORE_BOOT_WAIT_TIMEOUT_MS` to that time in milliseconds in `extraEnv`. An
error of PostgreSQL's that waiting cannot fix, one the pod cannot place, still
ends the pod after three more tries.

An image older than 18.5.0, such as Iron Bank's until it publishes 18.5.0,
exits instead when PostgreSQL does not answer as it starts. Each of those pods,
and the nginx pod when its image is that old, waits for PostgreSQL first in an
init container, `wait-for-postgres`, for up to five minutes:

```console
kubectl logs deployment/<release>-app -n <namespace> -c wait-for-postgres
```

While a pod applies the database migrations itself, with
`migrate.enabled: false`, `/status/ready` answers 503 with the migration it
applies and since when, and its log says so every 30 seconds. With the migrate
Job (`migrate.enabled: true`, the default), a pod waits for the Job to apply
the migrations its code needs: `/status/ready` answers 503 with the ones it
waits for and since when, and the Job's log says how they go.

While ClickHouse is away, what is sent to OneUptime is kept on the disk of the
pod that took it, or refused with 503 and `Retry-After`, so that its sender
keeps it and sends it again. A request that reads ClickHouse answers 503 with
`Retry-After` too. The migrate Job waits for ClickHouse, and a pod that applies
the migrations itself brings ClickHouse's tables to its release as soon as
ClickHouse answers, and uses them from then on.

## Pods that restart after an error in OneUptime's code

An error that OneUptime's code does not handle (a panic) ends the request, the
job or the monitor's check it happened in, and the pod keeps running: the
request is answered with an error, and the job is tried again like any job that
failed. A check has failed when the probe's code cannot read what its target
answered: the probe tries it again as often as the monitor says, then reports
that it could not read the answer, and its log says where in the code that was.
Two things restart the container:

- **A server pod** (app, worker, telemetry) or **a probe** exits with code 1
  when the error ends a part it cannot do without, such as what takes the
  queued jobs or hands out the checks. It first takes up to 10 seconds to
  finish its work and save its data.
- **A Runner** stops at once, on `SIGABRT` (exit code 134).

Either way its log has the lines that say where in the code it happened:

```text
thread '<thread>' panicked at crates/<crate>/src/<file>.rs:<line>:<column>:
<what went wrong>
```

`kubectl get pods -n <namespace>` shows how often each pod restarted. Read the
log of the running container, and with `--previous` that of the one before the
last restart:

```console
kubectl logs <pod> -n <namespace> | grep -A 5 "panicked at"
kubectl logs <pod> -n <namespace> --previous | grep -A 5 "panicked at"
```

The support bundle says how many such errors the server went on after, and
when the last one was (`processFaults`).

Send that log with your bug report. The Node.js releases could be told to keep
running after such an error (`EXIT_ON_UNCAUGHT_EXCEPTION`) or to stop after a
promise rejection nothing handled (`EXIT_ON_UNHANDLED_REJECTION`); the Rust
server reads neither, and the chart's notes and OneUptime Health name each when
`extraEnv` still sets it.

## PostgreSQL queries that wait for a lock

**OneUptime Health** counts the queries that have waited more than 30 seconds
for a lock, and names the session holding it, at the head of the chain: its
process ID, application, user, address and state, such as
`pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Five such waits are
something to fix, and one that has waited more than 5 minutes is worth a look.
A wait for one of OneUptime's own advisory locks never counts: a replica waits
for one while another runs the migrations, and writes held to a project's
limits take turns on purpose.

The usual cause is a session left in a transaction, such as a `psql` left open
after `BEGIN`. End it with the process ID the finding names. Its open
transaction is rolled back:

```console
kubectl -n <namespace> exec <release>-postgresql-0 -- psql -U postgres -d oneuptimedb -c "SELECT pg_terminate_backend(4123)"
```

With a PostgreSQL of your own, run the same statement as a superuser or as the
session's own user. Never end a session that runs a migration: the finding says
when the session holding the lock runs one of OneUptime's, and the queries
carry on once it is done.

## A PostgreSQL transaction held open, and tables vacuum has not cleaned

OneUptime's own sessions cannot hold a transaction open for long. Another client
of its database can: a `psql` left open after `BEGIN`, a long `pg_dump`, a
reporting tool, a prepared transaction nobody committed, or a replication slot
whose standby or consumer fell behind. Vacuum cannot remove a row such a
transaction may still see, so tables and their indexes grow and queries slow
down.

**OneUptime Health** names what has held a transaction open for more than an
hour: the session, with its process ID, application, user, address and state;
the prepared transaction, with its gid; or the replication slot. Past 6 hours,
or once it holds vacuum back by more than 100 million transaction IDs, it is
something to fix. A backup or a restore is said to be one: let it finish
unless it is stuck. Never end a session that runs a OneUptime migration.

End a session with the process ID the finding names. Its open transaction is
rolled back:

```console
kubectl -n <namespace> exec <release>-postgresql-0 -- psql -U postgres -d oneuptimedb -c "SELECT pg_terminate_backend(4123)"
```

OneUptime Health also names a table with more than a million dead rows, over a
fifth of its live rows, that vacuum has not cleaned for a day. Once nothing
holds vacuum back, vacuum the table the finding names:

```console
kubectl -n <namespace> exec <release>-postgresql-0 -- psql -U postgres -d oneuptimedb -c 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe"'
```

If it happens again, check that autovacuum is on, for PostgreSQL and for that
table.

## A datastore that does not answer, or OneUptime's PostgreSQL pool full

When PostgreSQL, ClickHouse or Valkey does not answer, **OneUptime Health**
says why, with the first line of the error: the connection was refused, the
host name does not resolve, TLS failed, authentication failed, the database
does not exist, the datastore has all the clients it allows, it is still
starting, or it cannot write to its disk. The fix names the values to set,
such as `externalPostgres.password` for a wrong PostgreSQL password, then
`helm upgrade`. A password or a connection string in the error is never shown.

PostgreSQL can answer while OneUptime's queries fail: every connection of the
pod's own pool is held, by slow or blocked queries, so each query waits for one
and fails. OneUptime Health then opens one connection of its own, outside the
pool, and says the pool is full while PostgreSQL answers. Its PostgreSQL lock
waits and long transactions name the sessions in the way: end those first. A
pool that was full as the check began and as it ended, with queries waiting, is
worth a look even while its queries still get through.

Each pod's pool holds `deployment.databaseMaxOpenConnections` connections, or
its component's own `databaseMaxOpenConnections`: 50 by default, fewer with a
scale profile. If OneUptime needs more, raise it within PostgreSQL's
`max_connections` (500 by default, in `postgresql.primary.configuration`), with
room for every pod's pool, then run `helm upgrade`:

```yaml
deployment:
  databaseMaxOpenConnections: 80
```

## Statements waiting in PgBouncer

With PgBouncer on (`pgbouncer.enabled`, or a scale profile from `medium` up),
PostgreSQL sees only the connections PgBouncer's pool opens: on each PgBouncer,
at most `pgbouncer.defaultPoolSize`, capped by `pgbouncer.maxDbConnections`.
Once they are all in use, statements wait in PgBouncer and, after
`pgbouncer.queryWaitTimeoutSeconds` (30 by default), are refused, while
PostgreSQL's own count stays well below its `max_connections`.

**Health > Capacity** reads PgBouncer's pool for this: **PostgreSQL
connections** is near its limit once a statement has waited a second in
PgBouncer, or statements wait at two reads a second apart, and the master
admins get an email. A pool that is full with nothing waiting is healthy.
Raise `pgbouncer.defaultPoolSize` and `pgbouncer.maxDbConnections` together
with PostgreSQL's `max_connections`, keeping `pgbouncer.replicaCount` x
`pgbouncer.maxDbConnections` below it, then run `helm upgrade`. Or give
PostgreSQL more CPU, so each statement holds its connection for less time.

Behind PgBouncer, **OneUptime Health** calls PostgreSQL's connections
something to fix only from 90% of what OneUptime's role can open: below that,
the pools are where they are meant to be.

## PostgreSQL's disk filling up

Every incident, alert, monitor status change and on-call event is saved in
PostgreSQL. When its volume fills, PostgreSQL refuses every write, and stops
once it cannot write its WAL: OneUptime stops with it.

The chart tells OneUptime the size of PostgreSQL's volume: the bundled
PostgreSQL's claim (`postgresql.primary.persistence.size`, 25Gi by default),
or CloudNativePG's (`postgresOperator.cnpg.persistence.size`). For a
PostgreSQL you run yourself, set `externalPostgres.volumeSize` to the size of
its disk. **OneUptime Health** then says how full the volume is, counting
every database and the WAL: worth a look from 80% used, something to fix from
90%. **Health > Capacity** emails the master admins too. Raise the size and
run `helm upgrade`: the volume grows in place when its StorageClass allows
volume expansion.

```console
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Storage such as `local-path`, which k3s uses, `hostPath` or NFS does not hold a
volume to its size: the disk under it then has more room than OneUptime counts.
Tell OneUptime the size of that disk with `extraEnv`, and set it again when you
grow the disk. The chart then leaves its own size out:

```yaml
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

A replication slot that nothing uses - a standby that was removed, a backup
or change-data-capture tool that stopped - keeps every WAL segment since it
was last used. OneUptime Health names one that keeps more than 1 GB, with the
command that drops it, and calls it something to fix past 10 GB or a fifth of
the volume. Drop it only when nothing needs it any more:

```console
kubectl -n <namespace> exec <release>-postgresql-0 -- psql -U postgres -c "SELECT pg_drop_replication_slot('old_standby')"
```

When PostgreSQL refuses a write because its disk is full, OneUptime Health
says so for 10 minutes after the last one, on any install, and, once
PostgreSQL no longer answers, says that its disk stopped it.

## Run it

```console
curl -fsSL https://oneuptime.example.com/install/diagnose -o diagnose.sh
chmod +x diagnose.sh

# Auto-detects namespace and helm release name
./diagnose.sh

# Or specify them explicitly
./diagnose.sh --namespace my-namespace --release my-oneuptime
```

Every OneUptime serves the `diagnose.sh` of its own release at
`/install/diagnose`: put the address you open OneUptime at in place of
`https://oneuptime.example.com`. `helm install` and `helm upgrade` print the
commands for your release, and so does `helm test` when it finds a problem.
While OneUptime does not answer, download it from
`https://oneuptime.com/install/diagnose` instead, the latest release's, which
checks earlier releases too. Inside an air gap, the folder `air-gap.sh save`
writes holds it.

It needs `kubectl`, with access to the cluster, and bash 3.2 or later: the
`/bin/bash` that comes with macOS runs it, and so does the bash of CentOS 7
or Amazon Linux 2. The report's first lines name the bash that ran it.

On a computer without bash, Windows included, the OneUptime CLI checks the
release with `kubectl` alone, and needs no bash, jq or curl:

```console
oneuptime doctor --kubernetes
oneuptime doctor --kubernetes --namespace my-namespace --release my-oneuptime --logs
```

It finds the namespace and the release as `diagnose.sh` does, takes
`--context`, `--logs`, `--since`, `--component`, `--json` and `--quiet` as it
does, and exits with the same codes. It checks what goes wrong first: each
pod and why one does not start or keeps restarting, the nodes they run on,
the migrate Job of an upgrade, the PersistentVolumeClaims, autoscaling, what
the chart found in your values, what OneUptime says is wrong with itself,
asked inside the app pod, and the address people open, from your computer.
Its findings have the ids and levels `diagnose.sh` gives them, and its
`--json` the same shape, with `tool` `oneuptime-doctor`. `diagnose.sh` also
checks the databases from inside their pods, resource use and the ingress,
and writes the support bundle.

It runs against kubectl's current context. To check another cluster
without switching to it, name its context:

```console
./diagnose.sh --context staging
```

If the cluster does not answer, or does not accept your credentials, it says
so with kubectl's error and stops. If OneUptime runs in more than one
namespace, it lists them and asks for `--namespace`.

## What it needs from Kubernetes

Before its checks, the script asks Kubernetes what it may do in OneUptime's
namespace (`kubectl auth can-i`). A check it may not run, or that Kubernetes
turns away, is skipped, and the summary lists it under COULD NOT CHECK with
the permission it needs, so a quiet report never just means that nothing was
looked at.

Cluster admins can run it as they are. For anyone else, this Role gives what
it needs and nothing more: it reads, and runs read-only commands (`node`,
`psql`, `clickhouse-client`, `valkey-cli`, `df`) inside OneUptime's pods. Set
the namespace, the Secrets' names (they start with your release name) and
the user, then `kubectl apply -f` it:

```yaml
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: oneuptime-diagnose
  namespace: oneuptime
rules:
  - apiGroups: [""]
    resources: ["pods", "pods/log", "events", "persistentvolumeclaims"]
    verbs: ["get", "list"]
  # OneUptime's own checks and the database checks run inside the pods:
  # kubectl exec asks for create, and for get when it goes over WebSockets.
  - apiGroups: [""]
    resources: ["pods/exec"]
    verbs: ["create", "get"]
  # The databases' passwords, and no other Secret. With CloudNativePG,
  # PostgreSQL's is oneuptime-postgresql-cnpg-superuser.
  - apiGroups: [""]
    resources: ["secrets"]
    resourceNames:
      - oneuptime-postgresql
      - oneuptime-clickhouse
      - oneuptime-valkey
    verbs: ["get"]
  - apiGroups: ["autoscaling"]
    resources: ["horizontalpodautoscalers"]
    verbs: ["get", "list"]
  - apiGroups: ["keda.sh"]
    resources: ["scaledobjects"]
    verbs: ["get", "list"]
  - apiGroups: ["metrics.k8s.io"]
    resources: ["pods"]
    verbs: ["get", "list"]
  # Whether an upgrade is stuck: the migrate Job, and the Deployments'
  # rollouts with the ReplicaSets they are between.
  - apiGroups: ["batch"]
    resources: ["jobs"]
    verbs: ["get", "list"]
  - apiGroups: ["apps"]
    resources: ["deployments", "replicasets"]
    verbs: ["get", "list"]
  # How people reach OneUptime: the gateway's Service and address, the
  # app's TRUSTED_PROXY_HOPS, and the chart's Ingress or Gateway API routes.
  - apiGroups: [""]
    resources: ["services"]
    verbs: ["get"]
  - apiGroups: ["apps"]
    resources: ["deployments"]
    verbs: ["get"]
  - apiGroups: ["networking.k8s.io"]
    resources: ["ingresses"]
    verbs: ["get"]
  - apiGroups: ["gateway.networking.k8s.io"]
    resources: ["httproutes", "grpcroutes"]
    verbs: ["get"]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata:
  name: oneuptime-diagnose
  namespace: oneuptime
subjects:
  - kind: User
    name: you@example.com
    apiGroup: rbac.authorization.k8s.io
roleRef:
  kind: Role
  name: oneuptime-diagnose
  apiGroup: rbac.authorization.k8s.io
```

A Role cannot list pods in every namespace, so with it pass `--namespace`, or
set the namespace in your context: the script looks there when Kubernetes
does not let it look everywhere. `kubectl auth can-i --list -n oneuptime`
shows what you may do.

Nodes belong to the cluster rather than to a namespace, so a Role cannot let
the script read their conditions (`nodes`: get, list), or read how full a
crashed database's volume is from its node (`nodes/proxy`: get). Without
them it says so in a line and goes on; they are not counted under COULD NOT
CHECK.

StorageClasses are the cluster's too. The script lists them
(`storageclasses`: list) only for a claim that is Pending and names no class,
to say whether the cluster has the default class the claim waits for.
Without that it says so in a line, and the claim's finding gives the usual
causes.

`helm list`, which the chart line asks, reads the release from its Secrets,
and this Role does not let anyone list Secrets. Without that, the line says
why the chart is not known, and nothing is counted under COULD NOT CHECK.

## Output

The script prints findings as it runs and ends with a summary grouped by
severity (CRITICAL / WARNING / COULD NOT CHECK / INFO). Each finding includes the affected
component, the symptom, and a specific action — usually the `values.yaml` key to
change and the `helm upgrade` command to apply it. COULD NOT CHECK lists the
checks that did not run, such as one that needs a permission Kubernetes did not
give you or one of OneUptime's own whose datastore did not answer, and why:
until they run, the report cannot say those parts are healthy.

A full report is saved to `oneuptime-diagnostic-<timestamp>.txt` in your current
directory. Attach this file to support tickets at
[oneuptime.com/support](https://oneuptime.com/support) so we can help diagnose
faster.

### The support bundle

When you ask for help, in a GitHub issue or at
[oneuptime.com/support](https://oneuptime.com/support), run it with `--bundle`
and attach the one archive it writes in your current directory,
`oneuptime-support-<host>-<UTC time>.tar.gz`. It is written while OneUptime is
down as well, in the layout `npm run doctor -- --bundle` writes on Docker
Compose:

| File | What it holds |
|---|---|
| `report.txt` | What the script printed. |
| `doctor.json` | OneUptime's own checks, when the app answers. |
| `bundle.json` | OneUptime's support bundle, the one a master admin downloads from the Admin Dashboard, when the app answers. |
| `containers/` | `kubectl get` of the release's pods, deployments, statefulsets, jobs, volumes and autoscalers; the events; `kubectl describe` of each pod that is not ready or has restarted; and the last 1,000 lines of each container's log, and of its run before the last restart. |
| `config/` | The Helm values (`helm get values`, when `helm` is installed) and the app's environment. |
| `versions.txt` | The versions of kubectl, Kubernetes, Helm, the chart and each container's image. |

Every secret is replaced by `[redacted]`: each value of the release's Secrets
the script can read, each Helm value and environment variable whose name says
it is secret, and what the app's own support bundle hides in text, such as the
password of a connection string or the token of an `Authorization` header.
The Role above reads only the databases' Secrets and not the Helm values,
which helm keeps in Secrets: the archive then says what it could not read, and
those values are hidden where a setting names them or a pattern finds them.
Only you can read the archive, and it is sent nowhere: you attach it
yourself. The logs can still name your users and what they monitor, so read
it before you share it.

The report names each query running in PostgreSQL and ClickHouse by its kind
alone, such as `SELECT`, because its text can hold your users' data;
`--include-queries` shows the text.
## Errors in the logs

With `--logs` the report also shows the errors each of OneUptime's pods
logged in the last hour, as `npm run doctor -- --logs` does on Docker
Compose: nginx, the app, the workers, ingest, the telemetry writer, the
probes, PostgreSQL, ClickHouse, Valkey and the migrate Job. It reads every
replica and every container, init containers too, and for a container that
restarted, the run before the restart, whose log says why it stopped. Each
line starts with its pod and its time, and each component shows its last 10
errors and how many there were:

```console
./diagnose.sh --logs                     # the last hour
./diagnose.sh --logs --since 6h          # the last 6 hours (90m, 2d)
./diagnose.sh --logs --component nginx   # nginx's pods only
```

A component is what a pod's `app` label names after the release name:
`app`, `nginx`, `clickhouse`, `migrate`, `probe-one`; `--component probe`
reads every probe. A line is an error when it says error, fatal, exception,
panic, failed or unhandled, the words the doctor looks for; a stack trace's
frames are left out.

Without the script, kubectl reads the same logs, as every pod of OneUptime
carries the label `appname=oneuptime`:

```console
kubectl logs -n <namespace> -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors \
  | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, kubectl reads only the last 10 lines of each log unless
`--tail=-1` says otherwise, and stops at the first pod still starting unless
`--ignore-errors` says otherwise. The run before a pod's last restart:
`kubectl logs <pod> -n <namespace> --previous`.

## Exit codes

It exits the way `oneuptime doctor --kubernetes` does, so a pipeline, a
post-sync job or `helm upgrade ... && ./diagnose.sh` can act on the result:

| Code | Meaning |
|---|---|
| `0` | Every check ran, and none found anything critical. |
| `1` | Something needs fixing: at least one finding is `CRITICAL`. |
| `2` | It could not run its checks, or some of them: there is no `kubectl`, the cluster cannot be reached, Kubernetes did not give a permission a check needs (see [What it needs from Kubernetes](#what-it-needs-from-kubernetes)), or one of OneUptime's own checks could not run. The summary lists those under COULD NOT CHECK. |

With `--exit-zero` it exits `0` whatever it finds. An option it does not know
still exits `2`. `npm run doctor` on Docker Compose exits `0` and `1` the same
way, and `2` only when it could not finish: OneUptime's checks that could not
run are notes there.

## For a script: --json and --quiet

`--json` prints only the run, as one JSON document, and exits with the code
the run exits with without it:

```console
./diagnose.sh --json
```

It is the shape `npm run doctor -- --json` prints on Docker Compose,
`Scripts/Install/DoctorReport.schema.json` in the repository: `tool` is
`diagnose-sh`, `target` names the kubectl context, namespace, release and
host it checked, `findings` lists each finding with its `id`, `level`
(`fix` for CRITICAL, `warn` for WARNING, `note` for INFO), `source`,
`component`, `title` and `fix`, and `skipped` lists what COULD NOT CHECK
lists. Each finding's `id`, such as `valkey-evictions`, stays the same from
version to version, whatever its words say, so match on it, never on
`title`. What OneUptime found of itself has `source` `server` and keeps the
id OneUptime gives it. While `schemaVersion` is `1`, fields and ids may be
added, and none is renamed or removed.

`--quiet` prints nothing when every check ran and none found anything
critical or worth a warning, and otherwise only those, with their actions:

```console
./diagnose.sh --quiet
```

With either, the report file is written only when `--output` names one.
Neither runs with `--bundle`, whose archive holds the report they do not
print: run `./diagnose.sh --bundle` on its own.

## Options

```console
./diagnose.sh --help              # show all flags
./diagnose.sh --no-color          # plain text (for piping/logging)
./diagnose.sh --output report.txt # custom report file path to send to OneUptime support
./diagnose.sh --bundle            # also write the support bundle to attach
./diagnose.sh --include-queries   # show the SQL of the queries running
./diagnose.sh --context staging   # check the cluster of another kubectl context
./diagnose.sh --logs              # and the errors each pod logged (--since, --component)
./diagnose.sh --exit-zero         # exit 0 whatever it finds
./diagnose.sh --json              # the run as one JSON document
./diagnose.sh --quiet             # nothing when all is well
./diagnose.sh --scheduled --json  # only the checks the chart's doctor CronJob makes
```
