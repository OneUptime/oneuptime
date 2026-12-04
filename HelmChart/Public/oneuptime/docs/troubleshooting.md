# Troubleshooting Performance Issues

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
still open, such as email and HTTPS, are listed and do not fail it. A test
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

It also prints what OneUptime says is wrong with itself, asked from inside the
app pod: PostgreSQL, ClickHouse and Valkey answer, the migrations, ClickHouse's
disks, the queues, the version, and the server's setup steps such as email and
probes. These are the same findings `npm run doctor` prints on Docker Compose
and the Admin Dashboard shows at the top of **OneUptime Health**.

When `encryptionSecret` is not the key the database was encrypted with - after
a reinstall that made a new `<release>-secrets` Secret, for example - the app,
the workers and the migrate Job stop at start, so nothing is written with the
wrong key. The script finds the reason in their logs and says which value to
set back. To start them with the key they have anyway, set
`ALLOW_ENCRYPTION_SECRET_MISMATCH` to `"true"` in the chart's `extraEnv`; see
[Secrets](https://oneuptime.com/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database).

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

## Run it

```console
curl -sLO https://raw.githubusercontent.com/OneUptime/oneuptime/main/HelmChart/Public/diagnose.sh
chmod +x diagnose.sh

# Auto-detects namespace and helm release name
./diagnose.sh

# Or specify them explicitly
./diagnose.sh --namespace my-namespace --release my-oneuptime
```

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

## Options

```console
./diagnose.sh --help              # show all flags
./diagnose.sh --no-color          # plain text (for piping/logging)
./diagnose.sh --output report.txt # custom report file path to send to OneUptime support
./diagnose.sh --bundle            # also write the support bundle to attach
./diagnose.sh --include-queries   # show the SQL of the queries running
./diagnose.sh --context staging   # check the cluster of another kubectl context
./diagnose.sh --exit-zero         # exit 0 whatever it finds
```
