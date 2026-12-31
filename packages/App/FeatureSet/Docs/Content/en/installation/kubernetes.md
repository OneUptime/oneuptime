# Kubernetes and Helm

Run OneUptime on your own Kubernetes cluster with the Helm chart. Your OneUptime server serves this page itself, so it opens without a route to the internet and describes the chart of the version you run. Every value the chart takes is in the chart's own docs, on [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Install the chart](#install-the-chart): One values file and two commands.
- [Back up your data](#back-up-your-data): PostgreSQL and ClickHouse, to storage outside the cluster.
- [Keep your keys](#keep-your-keys): What your backups cannot be read without.
- [Watch OneUptime from outside](#watch-oneuptime-from-outside): Hear when it stops, from somewhere else.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## Install the chart

Create a `values.yaml` with the domain name or IP address people will use, without `http://`, and the size to run:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out. Or have a script read your cluster and write `values.yaml` for you: see [Or have configure.sh write it](#or-have-configuresh-write-it).

Then install the chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**It worked when** `kubectl get pods` shows every pod `Running` and the address opens OneUptime. The [Self-Hosting Guide](/docs/installation/self-hosting-guide) goes on from there: HTTPS, the admin account, and email, SMS and calls.

To check it from inside the cluster, run `helm test my-oneuptime --logs`. It asks OneUptime what is wrong with itself, such as a database it cannot reach or a migration that failed, and prints each problem with its fix. The setup steps a new server still has open, such as email and HTTPS, are listed and do not fail it.

### Or have configure.sh write it

`configure.sh` reads your cluster, asks what the Docker Compose installer asks, and writes a commented `values.yaml` for the chart:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

It asks for the address people open; how they reach OneUptime (the chart's own load balancer, your ingress controller, your Gateway, or a port on every node); where HTTPS ends (at the chart's gateway with a certificate from Let's Encrypt, at your ingress controller, Gateway or proxy, or nowhere); the size; databases of your own, if any; and whether a GitOps tool installs the chart. Each question offers the answer that suits the cluster it read.

It reads the cluster of `kubectl`'s current context with `kubectl get`, and changes nothing there:

- the nodes, to see which cloud they run on and what `scale: auto` would choose from them;
- whether a `LoadBalancer` Service gets an address there: a cloud's load balancers, MetalLB or Cilium;
- the ingress classes, Gateways and cert-manager's ClusterIssuers;
- the StorageClasses: when none is the default, it says so and offers those there are;
- the namespace's Pod Security level, and whether the cluster is OpenShift or GKE Autopilot;
- whether KEDA or CloudNativePG already runs there;
- what the address resolves to.

The values it writes say how people reach OneUptime and where TLS ends in one word each, `exposure` and `tls`, with a comment on each setting. It checks them against the chart with `helm template`, then prints the `helm upgrade --install` command that installs OneUptime with them. It asks for no password and writes none to a file. Databases of your own, and a GitOps tool that renders the chart with `helm template`, need Secrets, and for those it writes `oneuptime-secrets.sh`, the `kubectl create secret` commands to run once before the first install.

To run it without questions, in CI for instance, set `ONEUPTIME_HOST` and any other answer as a variable; `bash configure.sh --help` lists them:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

It needs `kubectl` and `helm`, and bash 3.2 or later, the `/bin/bash` of macOS. Without a cluster it can reach, it writes the values from your answers alone.

### Create the admin account

The first account on a new server becomes its master admin, and only the sign-up link that holds the server's setup token can create it. The chart keeps the token in the `my-oneuptime-secrets` Secret, and `helm install` prints the command that prints the link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

To have OneUptime create the account as it starts, with no browser, put its password in a Secret and name it in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Once the server has an account, neither is used, and you can delete that Secret. To have sign-up off from the first start, so that only people invited to a project can create an account, also set `disableSignup: true`. OneUptime reads it once, while the server is new: from then on, **Let people sign up** under **Settings > Authentication** in the Admin Dashboard decides.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

### Check it without bash

On a computer without bash, Windows included, the [OneUptime CLI](/docs/cli/index) checks the release with `kubectl` alone:

```bash
oneuptime doctor --kubernetes
```

It finds the release and its namespace as `diagnose.sh` does, and takes `--namespace`, `--release`, `--context`, `--logs` and `--json` as it does. It checks what goes wrong first, with the ids `diagnose.sh` gives its findings and the same exit codes: each pod and why one does not start, the nodes, the migrate Job of an upgrade, the volumes, autoscaling, what the chart found in your values, what OneUptime says is wrong with itself, and the address people open, from your computer. `diagnose.sh` also checks the databases from inside their pods, resource use and the ingress, and writes the support bundle.

## Back up your data

OneUptime keeps its data on the cluster's persistent volumes: PostgreSQL holds your projects, monitors, incidents, status pages and users, and ClickHouse holds your logs, traces and metrics. Back both up to storage outside the cluster, in one of these ways:

- **Scheduled backups in the Enterprise Edition.** Set them up in the Admin Dashboard under **Settings > Backups**. See [Backups](/docs/installation/backups).
- **Your cloud provider's backups of the persistent volumes**, such as scheduled snapshots of the PostgreSQL and ClickHouse disks.
- **CloudNativePG's volume snapshot backups**, when PostgreSQL runs on the CloudNativePG operator. Turn them on in `values.yaml`, then apply the change:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

The schedule above backs PostgreSQL up every day at 03:00. CloudNativePG does not delete old volume snapshots, so delete the ones you no longer need yourself. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### Tell OneUptime about your backups

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

The Backups item on the Admin Dashboard's **Server Setup** page then shows when the last backup finished. It says so when the last one failed, and it shows your backups as out of date when none has finished for 7 days.

With CloudNativePG's backups on, the chart tells OneUptime about them for you: every hour, a small CronJob reports how the newest one went. To turn that off, set `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

With Velero, add a post-backup hook to your Schedule. Velero runs it in the OneUptime app pod, which has the cluster key, after it backs up that pod. It tells OneUptime that a backup ran, though not whether every part of it worked:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

## Keep your keys

What OneUptime encrypts can only be read with the `encryptionSecret` it was encrypted with. Set `oneuptimeSecret` and `encryptionSecret` yourself in `values.yaml`, so that no upgrade replaces them, and keep a copy with your backups, outside the cluster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Watch OneUptime from outside

OneUptime tells its master admins when its email, its probes or its databases fail, but it tells them from inside. When the cluster, PostgreSQL, Valkey or the worker pods stop, nothing inside it can tell anyone. So watch it from somewhere else too: from OneUptime Cloud, from a second OneUptime, or from any uptime service.

Send a heartbeat: a request OneUptime sends every minute while it is well, that is while PostgreSQL, ClickHouse and Valkey answer and a server takes its background jobs. On OneUptime Cloud or another OneUptime, [create an Incoming Request monitor](/docs/monitor/incoming-request-monitor#creating-an-incoming-request-monitor) that goes offline when no request comes in, as in [Alert when pings stop](/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch). Put its heartbeat URL in `values.yaml`, then apply the change:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Each request is a POST of the OneUptime version, and nothing else. The top of **OneUptime Health** in the Admin Dashboard shows when the last one was sent and what the URL answered.

When the monitor's project [requires a secret on every request](/docs/monitor/incoming-request-monitor#require-a-secret-on-every-request), or another service asks for a bearer token, set that secret as well. Each request then carries it, as `Authorization: Bearer`, and no other address is sent it:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

Without a secret, or with a wrong one, such a project answers `401`, and **OneUptime Health** says so.

The URL holds the monitor's key, so the chart keeps it in a Secret, as it keeps the secret, and OneUptime's pods read both there. To use a Secret of your own instead, put the URL in it under the key `heartbeatUrl`, and the secret, if there is one, under `heartbeatSecret`. Then name only that Secret:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

Point an HTTP monitor at `https://<host>/status/health` as well. It answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. `/status/database`, `/status/global-cache` and `/status/analytics-database` answer `200` while PostgreSQL, Valkey and ClickHouse do.

## Troubleshooting

Start with [`diagnose.sh`](#check-your-installation), on a computer whose `kubectl` reaches the cluster. It checks the pods, the databases, the volumes, the ingress and the address people open, then prints what OneUptime says is wrong with itself, each with its fix and a link to its guide:

```bash
bash diagnose.sh
```

The Admin Dashboard lists the same findings at the top of **OneUptime Health**, and [OneUptime Health](/docs/self-hosted/oneuptime-health) explains each one, with the commands that confirm and fix it. `helm test my-oneuptime --logs` asks OneUptime for them from inside the cluster, with nothing to download.

To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

### What the chart warns about

`helm install` and `helm upgrade` end with the chart's warnings about your values: incoming email that is refused, settings that no longer reach the cache, a second way in around your ingress controller, autoscaling that cannot work, and more. They scroll away in a CI log, and Argo CD and Flux never show them. The chart also renders them into the ConfigMap `<release>-chart-findings`, which the app pods mount: **OneUptime Health** lists each warning with its fix, and `diagnose.sh` prints them before anything else.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Change the value each warning names in your Helm values and run `helm upgrade`, or sync the application in Argo CD: a warning is gone once the chart renders without it. When **OneUptime Health** says it could not read them, run `helm upgrade` or sync again, so the chart writes the ConfigMap again.

### Pods are not ready

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** no node has the CPU or memory the pod asks for, or its volume claim is not bound. `kubectl describe pod` says which.
- **Running, but not ready:** as it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL answers, so Kubernetes does not restart it. Its log says why it waits, such as a password the database refuses. Fix what the line names in your Helm values, then run `helm upgrade`. No pod waits for ClickHouse or Valkey: while one of them does not answer, the pod's log and **OneUptime Health** say so. After an upgrade, the new pods also wait for the release's migrations: see [The migrate Job failed](#the-migrate-job-failed).
- **CrashLoopBackOff:** the log of the run before the last restart says why it stopped, and `diagnose.sh` names the container, how its last run ended and the first error line of that run's log. `OOMKilled` in `kubectl describe pod` means it needs more memory: raise `resources.limits.memory` in its section of your Helm values, then run `helm upgrade`.
- **ImagePullBackOff:** the cluster cannot pull the image. Check that its nodes reach the registry.

What the app's pods wait for, in their log:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### The migrate Job failed

With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. With `migrate.hook: true`, `helm upgrade` waits for the Job, and fails when it fails. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes. Read its log:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Fix what the log names, then run the migrations again, as [Run the migrations again](/docs/installation/upgrading#run-the-migrations-again) shows.

### The address does not open, or its certificate is not trusted

`diagnose.sh` asks the address people open, from inside the cluster and from your computer, and says what it found. Then look at what stands in front of OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

With your own ingress controller (`ingress.enabled`), check that the Ingress has an address and that its host is your `host`. With cert-manager, `kubectl describe certificate` says why a certificate was not issued or renewed. [Turn on HTTPS](/docs/installation/self-hosting-guide#turn-on-https) covers each way.

### A volume is full

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Raise the volume's size in your Helm values, `postgresql.primary.persistence.size` or `clickhouse.persistence.size`, then run `helm upgrade`: the chart grows the claim in place when its storage class allows it. Automatic pruning, on the **ClickHouse** page of OneUptime Health, keeps ClickHouse's disk from filling.

### Background jobs do not run

The `app` pods run the background jobs, unless `worker.enabled` moves them to `my-oneuptime-worker` pods. While no pod takes a queue's jobs, paging and notifications wait:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[When no server works the queues](/docs/self-hosted/architecture#when-no-server-works-the-queues) says how to have them taken again.

### Live updates do not reach the browser

Pages update on their own through a WebSocket to `/realtime/socket`, or by long-polling where a WebSocket cannot open. The chart's gateway passes both on, and keeps each page's long-polling requests on one app pod. Behind your own ingress controller, check that:

- the Ingress points at the gateway, as it does unless you set `ingress.serviceName`;
- the controller passes the `Upgrade` and `Connection` headers on: ingress-nginx and Traefik do by default;
- the controller keeps a connection open for longer than a minute. With `ingress.className: nginx` the chart sets 300-second timeouts. For another controller, set its read and send timeouts above 60 seconds in `ingress.annotations`, then run `helm upgrade`.

The top of **OneUptime Health** tests live updates from your browser, and says what stopped them.

## Next steps

:::cards
- [Self-Hosting Guide](/docs/installation/self-hosting-guide): From an empty cluster to a server that pages you.
- [Upgrading](/docs/installation/upgrading): Back up before every upgrade.
- [Backups](/docs/installation/backups): The Enterprise Edition's scheduled backups.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
