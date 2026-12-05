# Kubernetes and Helm

Run OneUptime on your own Kubernetes cluster with the Helm chart. Your OneUptime server serves this page itself, so it opens without a route to the internet and describes the chart of the version you run. Every value the chart takes is in the chart's own docs, on [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Install the chart](#install-the-chart): One values file and two commands.
- [Back up your data](#back-up-your-data): PostgreSQL and ClickHouse, to storage outside the cluster.
- [Keep your keys](#keep-your-keys): What your backups cannot be read without.
- [Watch OneUptime from outside](#watch-oneuptime-from-outside): Hear when it stops, from somewhere else.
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

### Tell OneUptime about your backups

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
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
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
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

Point an HTTP monitor at `https://<host>/status/health` as well. It answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. `/status/database`, `/status/global-cache` and `/status/analytics-database` answer `200` while PostgreSQL, Valkey and ClickHouse do.

## Next steps

:::cards
- [Self-Hosting Guide](/docs/installation/self-hosting-guide): From an empty cluster to a server that pages you.
- [Upgrading](/docs/installation/upgrading): Back up before every upgrade.
- [Backups](/docs/installation/backups): The Enterprise Edition's scheduled backups.
:::
