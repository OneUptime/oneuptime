# Kubernetes and Helm

Run OneUptime on your own Kubernetes cluster with the Helm chart. Your OneUptime server serves this page itself, so it opens without a route to the internet and describes the chart of the version you run. Every value the chart takes is in the chart's own docs, on [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Install the chart](#install-the-chart): One values file and two commands.
- [Back up your data](#back-up-your-data): PostgreSQL and ClickHouse, to storage outside the cluster.
- [Keep your keys](#keep-your-keys): What your backups cannot be read without.
- [Watch OneUptime from outside](#watch-oneuptime-from-outside): Hear when it stops, from somewhere else.
- [Troubleshooting](#troubleshooting): What diagnose.sh and the pods' logs say when something does not work.
:::

## Install the chart

Create a `values.yaml` with the domain name or IP address people will use, without `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

Then install the chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**It worked when** `kubectl get pods` shows every pod `Running` and the address opens OneUptime. The [Self-Hosting Guide](/docs/installation/self-hosting-guide) goes on from there: HTTPS, the admin account, and email, SMS and calls.

To check it from inside the cluster, run `helm test my-oneuptime --logs`. It asks OneUptime what is wrong with itself, such as a database it cannot reach or a migration that failed, and prints each problem with its fix. The setup steps a new server still has open, such as email and HTTPS, are listed and do not fail it.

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

The schedule above backs PostgreSQL up every day at 03:00. CloudNativePG does not delete old volume snapshots, so delete the ones you no longer need yourself.

OneUptime cannot see backups made outside it. Once yours run, click **This server is backed up** on the Backups item of the Admin Dashboard's **Server Setup** page. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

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

Point an HTTP monitor at `https://<host>/status/health` as well. It answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. `/status/database`, `/status/global-cache` and `/status/analytics-database` answer `200` while PostgreSQL, Valkey and ClickHouse do.

## Troubleshooting

Start with [`diagnose.sh`](#check-your-installation): it names most problems, each with its fix. To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

:::details A pod is not ready, and its log says what it waits for
As it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL, Valkey and ClickHouse answer, so Kubernetes does not restart it. Its log says which one it waits for and why, such as a password the database refuses:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

Fix what the line names in `values.yaml`, then run `helm upgrade`.
:::

:::details A pod restarts again and again
`kubectl get pods` shows how often each pod restarted. The log of the run before the last restart says why it stopped:

```bash
kubectl logs <pod> --previous
```

`diagnose.sh` names a container in a crash loop, how its last run ended and the first error line of that run's log.
:::

:::details helm upgrade returned, but the new pods are not ready
With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes.
:::

## Next steps

:::cards
- [Self-Hosting Guide](/docs/installation/self-hosting-guide): From an empty cluster to a server that pages you.
- [Upgrading](/docs/installation/upgrading): Back up before every upgrade.
- [Backups](/docs/installation/backups): The Enterprise Edition's scheduled backups.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
