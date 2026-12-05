# Kubernetes and Helm

Run OneUptime on your own Kubernetes cluster with the Helm chart. Your OneUptime server serves this page itself, so it opens without a route to the internet and describes the chart of the version you run. Every value the chart takes is in the chart's own docs, on [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Install the chart](#install-the-chart): One values file and two commands.
- [Back up your data](#back-up-your-data): PostgreSQL and ClickHouse, to storage outside the cluster.
- [Keep your keys](#keep-your-keys): What your backups cannot be read without.
- [Watch OneUptime from outside](#watch-oneuptime-from-outside): Hear when it stops, from somewhere else.
:::

## Install the chart

Create a `values.yaml` with the domain name or IP address people will use, without `http://`, and the size to run:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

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

## Next steps

:::cards
- [Self-Hosting Guide](/docs/installation/self-hosting-guide): From an empty cluster to a server that pages you.
- [Upgrading](/docs/installation/upgrading): Back up before every upgrade.
- [Backups](/docs/installation/backups): The Enterprise Edition's scheduled backups.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
