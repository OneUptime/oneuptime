# Troubleshooting Performance Issues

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
./diagnose.sh --context staging   # check the cluster of another kubectl context
./diagnose.sh --exit-zero         # exit 0 whatever it finds
```
