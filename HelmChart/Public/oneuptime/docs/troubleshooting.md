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
OneUptime's checks that could not run, such as whether a server takes jobs
from the queues where Valkey does not list its connections: while one could
not run, it says how many found nothing instead of that they pass. A test
that passes looks like:

```console
Checking OneUptime from inside the cluster: release my-oneuptime, namespace oneuptime.
  ✓ OneUptime's own checks pass: PostgreSQL, ClickHouse and Valkey answer, the migrations are applied and the queues are moving.
  ✓ OneUptime 18.4.0 answers.
  ! Still to set up on this server: Email, HTTPS. These do not fail helm test.
      Fix: Finish them on the Server Setup page: http://localhost/admin/setup
  ✓ The ingress gateway my-oneuptime-nginx serves OneUptime for localhost.

OneUptime passed helm test.
```

It does not ask the address people open, because many load balancers do not
answer a request from inside their own cluster. To have it ask anyway, set
`testHook.external: true`; that result is labelled as an external check. Argo
CD does not run `helm test`.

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
a warning. A Deployment whose new pods have not been Ready for more than five
minutes is a finding that names the images of its new and old ReplicaSets,
and quotes what a new pod says it waits for. Kubernetes deletes the migrate
Job and its log a day after it finishes; OneUptime keeps the migration that
failed and its error, and says so among its own findings below, asked of a pod
of the release that still serves.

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
pod connects to PostgreSQL, Valkey and ClickHouse. It waits for each one until
it answers, so Kubernetes does not restart it: `/status/live` answers, and `/status/ready`
answers 503 with the one it waits for and why. Its log says the same each time
it tries again, after 5, 10 and 20 seconds, then every 30 seconds:

```text
Waiting for Valkey at oneuptime-valkey.oneuptime.svc.cluster.local:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

`diagnose.sh` prints that cause and what to check. To read it yourself:

```console
kubectl logs deployment/<release>-app -n <namespace> | grep "Waiting for"
```

Fix what the line names in your values, then run `helm upgrade`. To have a pod
exit after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` to that time in
milliseconds in `extraEnv`. An error that waiting cannot fix, such as a failed
database migration, still ends the pod after three more tries.

While a pod applies the database migrations itself, with
`migrate.enabled: false`, `/status/ready` answers 503 with the migration it
applies and since when, and its log says so every 30 seconds.

The ingest pods (`ingest.enabled`, on with the `large` and `petabyte` scale
profiles) do not wait for ClickHouse: they start without it, as they queue
what they receive in Valkey. They try ClickHouse again every 10 seconds and
connect as soon as it answers, without a restart. Until then, a request that
reads or writes ClickHouse, such as the network flows a probe sends, answers
503 with `Retry-After`, and the probe sends it again. The log says so once as
the pod starts, and once when it has connected:

```text
ClickHouse at oneuptime-clickhouse.oneuptime.svc.cluster.local:8123 is not connected: connection refused (ECONNREFUSED). Check that ClickHouse is running, and CLICKHOUSE_HOST and CLICKHOUSE_PORT in config.env (Helm: externalClickhouse.host and externalClickhouse.port). This process (APP_ROLE=ingest) runs on without it: until it connects, its requests that read or write ClickHouse answer 503 with Retry-After. Trying again every 10 s.
```

To read it:

```console
kubectl logs deployment/<release>-ingest -n <namespace> | grep "ClickHouse at"
```

## Pods that restart after an error in OneUptime's code

An error that OneUptime's code does not catch ends the pod's process, and
Kubernetes starts it again: the process cannot know what the error left half
done. Before it exits with code 1, it takes up to 10 seconds to finish its
queue jobs and save the data it holds. Its log has the error, the pod's role,
the version and where in the code the error happened:

```text
Uncaught exception in api (APP_ROLE=worker), version 18.3.1. Exiting with code 1 so Docker or Kubernetes starts it again, after up to 10 s finishing its work and saving its data. Set EXIT_ON_UNCAUGHT_EXCEPTION=false to keep it running instead. TypeError: Cannot read properties of undefined (reading 'id')
    at ...
```

`kubectl get pods -n <namespace>` shows how often each pod restarted. The log
of the container that exited stays until the next restart:

```console
kubectl logs <pod> -n <namespace> --previous | grep -A 20 "Uncaught exception"
```

Send that log with your bug report. To keep pods running after such an error
until it is fixed, set this in your values and run `helm upgrade`:

```yaml
extraEnv:
  - name: EXIT_ON_UNCAUGHT_EXCEPTION
    value: "false"
```

A connection's error that nothing listened for, such as `ECONNRESET`, ends that
connection only: it is logged, and the pod keeps running. A promise rejection
that nothing handled is logged with its stack, on a line that starts with
`Unhandled promise rejection`, and the pod keeps running. To have it exit then
too, set `EXIT_ON_UNHANDLED_REJECTION` to `"true"` in `extraEnv`. The support
bundle in the Admin Dashboard counts both since the pod started.

A queue worker that stops taking jobs while nothing stopped it makes
`/status/live` fail, so Kubernetes restarts that pod too. Its log says which
queue: `Queue worker for <queue> stopped taking jobs`.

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
commands for your release. While OneUptime does not answer, download it from
`https://oneuptime.com/install/diagnose` instead, the latest release's, which
checks earlier releases too. Inside an air gap, the folder `air-gap.sh save`
writes holds it.

It needs `kubectl`, with access to the cluster, and bash 3.2 or later: the
`/bin/bash` that comes with macOS runs it, and so does the bash of CentOS 7
or Amazon Linux 2. The report's first lines name the bash that ran it.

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
give you, and why: until they run, the report cannot say those parts are healthy.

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

It exits the way `npm run doctor` does on Docker Compose, so a pipeline, a
post-sync job or `helm upgrade ... && ./diagnose.sh` can act on the result:

| Code | Meaning |
|---|---|
| `0` | Every check ran, and none found anything critical. |
| `1` | Something needs fixing: at least one finding is `CRITICAL`. |
| `2` | It could not run its checks, or some of them: there is no `kubectl`, the cluster cannot be reached, or Kubernetes did not give a permission a check needs (see [What it needs from Kubernetes](#what-it-needs-from-kubernetes)). The summary lists those under COULD NOT CHECK. |

With `--exit-zero` it exits `0` whatever it finds. An option it does not know
still exits `2`.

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
```
