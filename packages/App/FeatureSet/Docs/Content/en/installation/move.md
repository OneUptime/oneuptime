# Move OneUptime

Move a self-hosted OneUptime, with its users, monitors, incidents, stored credentials and probes, to a new Docker Compose server, from Docker Compose to Kubernetes, to a new Kubernetes cluster, or from the bundled PostgreSQL to one your cloud provider runs. The commands are those of OneUptime 18.4, its scripts and its Helm chart.

:::cards
- [Before you move](#before-you-move): The order every move keeps, and why.
- [Docker Compose to Docker Compose](#docker-compose-to-docker-compose): The same installation on a new server.
- [Docker Compose to Kubernetes](#docker-compose-to-kubernetes): From `config.env` to the Helm chart.
- [Kubernetes to Kubernetes](#kubernetes-to-kubernetes): A release on a new cluster.
- [Onto a managed PostgreSQL](#onto-a-managed-postgresql): Amazon RDS, Cloud SQL or Azure Database for PostgreSQL in place of the bundled one.
- [Settings and chart values](#settings-and-chart-values): Which value of the chart each `config.env` setting becomes.
:::

## Before you move

Every move takes the same steps, in this order:

1. **Keys first.** Give the new installation the old one's `ENCRYPTION_SECRET` and its other keys before it starts for the first time. OneUptime encrypts the credentials it stores with `ENCRYPTION_SECRET`, and does not start on a database encrypted with another key. PostgreSQL takes its password only when it creates its database, and a probe keeps its monitors only with its own key.
2. **The same version on both.** Update the old installation first, then install that version on the new one. A backup restores onto a newer version too, but a move and an upgrade at once leave two causes for one problem.
3. **Back up with OneUptime stopped.** Stop OneUptime, keep its databases running, and back them up: nothing is written after the backup.
4. **Restore into an empty database.** The new installation's database has never had OneUptime start on it.
5. **Move ClickHouse, or start without your telemetry.** ClickHouse holds your logs, traces and metrics. Its own `BACKUP` and `RESTORE` move them. Skip both, and the new installation starts with none.
6. **Start, and check.** OneUptime starts only when `ENCRYPTION_SECRET` is the key its data was encrypted with. Sign in, find your monitors, and open **OneUptime Health** in the Admin Dashboard: it lists nothing to fix.
7. **Switch DNS, and point your probes at the new installation.** Keep the old one stopped: two installations of the same data both page your team.

Where a Valkey runs, as on Kubernetes, it holds caches, counts, locks and the workflow approvals nobody has answered yet, and nothing in it moves: have those approvals answered first. Without one, as on Docker Compose, the approvals are in PostgreSQL and move with it. Keep the old installation, its volumes and its backups until the new one has run as you expect for a few days.

On the Enterprise Edition, the backups the Admin Dashboard makes restore on the new installation, on Docker Compose or on Kubernetes, so they move an installation from Docker Compose to the Helm chart too: see [Move to a new server](/docs/installation/backups#move-to-a-new-server). Its first step is this page's first step: the keys.

## Docker Compose to Docker Compose

Run each command in the `oneuptime` folder of the server it names.

:::steps
### Copy config.env to the new server

On the new server, clone the release branch, as [Install OneUptime](/docs/installation/docker-compose#install-oneuptime) does, and copy the old server's `config.env` into the new folder. Put your old server's address and folder in place of `you@old-server:oneuptime`:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

Do not run `npm start` yet: the first start creates the databases, with the passwords in `config.env`. Keep `HOST` as it is: links in emails, status pages, probes and agents all use it. A key OneUptime reads from a file (see [Read secrets from files](/docs/self-hosted/hardening#read-secrets-from-files)) is not in `config.env`: copy that file and your `docker-compose.override.yml` too, to the same paths.

### Update the old server

Update the old server to the latest release, as [Update OneUptime](/docs/installation/docker-compose#update-oneuptime) says, so both run the same version:

```bash
git checkout release
npm run update
```

Then check that the version the old server runs is the one the new folder holds:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Run the first line anywhere, with your address, and the second in the new server's `oneuptime` folder.

### Stop the old server and back it up

On the old server, stop OneUptime, start PostgreSQL and ClickHouse alone, and back them up:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` writes PostgreSQL's backup to `Backups/db-<date>T<time>Z-v<version>.backup`, and has ClickHouse write its own, `move`, into its volume. The last line copies that to the `move-clickhouse` folder. ClickHouse's backup needs room for its data twice: in its volume, and in `move-clickhouse`. To leave your telemetry behind, run `npm run backup` alone, and skip [Restore ClickHouse on the new server](#restore-clickhouse-on-the-new-server).

Then stop the old server's databases too:

```bash
npm stop
```

### Copy the backups to the new server

From the old server:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### Start the new server's databases

On the new server, start PostgreSQL and ClickHouse alone. PostgreSQL creates its database with the password in `config.env`, and the database is empty:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### Restore ClickHouse on the new server

Copy ClickHouse's backup into its volume, make it ClickHouse's, and restore it:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

The last line prints the restore's id and `RESTORED`. `oneuptime` is `CLICKHOUSE_DATABASE` in `config.env`: put yours in its place if you changed it. ClickHouse comes before PostgreSQL because OneUptime starts once PostgreSQL is restored, with the `npm start` below.

### Restore PostgreSQL on the new server

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops if it is not. It restores the backup into a new database, brings it up to this version, and puts it in place of the empty one. `--no-safety-backup` leaves out a backup of the empty database. OneUptime was not running, so the restore leaves starting it to `npm start`, which ends with **OneUptime is up!** See [Back up and restore](/docs/installation/docker-compose#back-up-and-restore) for what the restore does at each step.

### Check the new server

OneUptime started, so `ENCRYPTION_SECRET` is the key your data was encrypted with: OneUptime does not start on a database encrypted with another one. Sign in with an account of the old server, and find your projects, monitors and incidents. In the Admin Dashboard, **OneUptime Health** lists nothing to fix. Then delete the copies of ClickHouse's backup, on both servers:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

On the old server, `move` is in the `clickhouse` volume, which stays as it is until you delete the volume.

### Point DNS at the new server

Point `HOST`'s DNS record at the new server. Its probe and its runner run with the old keys, so they are the old server's, monitors and all. Probes, agents and collectors you run elsewhere connect to `HOST`, and follow the DNS record. Keep the old server stopped, with its volumes, until the new one has run as you expect for a few days.
:::

## Docker Compose to Kubernetes

`npm run export-helm-values` turns `config.env` into the Helm chart's values, and the data moves as backups. Set these first, on the computer you run `helm` and `kubectl` on:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Export config.env to Helm values

On the Docker Compose server, in the `oneuptime` folder:

```bash
npm run export-helm-values
```

It writes `oneuptime-values.yaml`: the chart's values for every setting `config.env` changed from `config.example.env`, and always for the address, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, the probe's and the runner's keys and the database passwords. A setting OneUptime reads that the chart has no value of its own for goes into `extraEnv`. It prints the value each setting became, and names each setting it did not carry, with why: read that list. The file holds your keys, so keep it as safe as `config.env`. Copy it to the computer you run `helm` on.

A setting still at a default that an older `config.example.env` shipped, such as `VAPID_SUBJECT=mailto:support@oneuptime.com`, is not one you chose. If `npm run update` changes that default on its own, the export leaves the setting to the chart's default. If `npm run update` leaves it for you to decide, the export carries it. Either way, the export names the setting and says why. A setting that `ONEUPTIME_KEEP_OLD_DEFAULTS` names is carried as yours.

A PostgreSQL, ClickHouse or Valkey of your own, named by `DATABASE_HOST`, `CLICKHOUSE_HOST` or `VALKEY_HOST`, goes to `externalPostgres`, `externalClickhouse` or `externalValkey`, and the chart's own is turned off. Your data is already there: skip its backup and its restore below.

### Install the chart at the same version

Find the version the Docker Compose server runs, then install the chart of that version, with OneUptime's own pods off for now: `deployment.disableDeployments` starts PostgreSQL, ClickHouse and Valkey alone.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Add `-f values.yaml` with what the cluster needs that Docker Compose did not, such as its ingress: see [Install the chart](/docs/installation/kubernetes#install-the-chart). Wait until `kubectl get pods -n $NAMESPACE` shows the PostgreSQL, ClickHouse and Valkey pods `Running`.

### Stop Docker Compose and back it up

On the Docker Compose server, stop OneUptime, start PostgreSQL and ClickHouse alone, and back them up:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Copy `Backups/db-<date>T<time>Z-v<version>.backup` and the `move-clickhouse` folder to the computer you run `kubectl` on. To leave your telemetry behind, run `npm run backup` alone, and skip [Restore ClickHouse on Kubernetes](#restore-clickhouse-on-kubernetes).

### Restore PostgreSQL on Kubernetes

Copy the backup into the PostgreSQL pod, and check that the database is empty:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

It prints `0`: OneUptime has not started on it. Restore the backup into it, with the flags `npm run restore` uses, then delete the copy:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` is the chart's database, `postgresql.auth.database`, which a `DATABASE_NAME` of your own was exported to. These steps are for the chart's own PostgreSQL. For CloudNativePG, move onto it first, then follow [Migrating to CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### Restore ClickHouse on Kubernetes

Copy ClickHouse's backup into its pod, make it ClickHouse's, restore it, then delete the copy:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

The restore prints its id and `RESTORED`. These steps are for the chart's own ClickHouse, which keeps its data on the pod's volume: it needs room for the backup beside the data.

### Start OneUptime on Kubernetes

Upgrade the release without `deployment.disableDeployments`, with the same version and values files:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

The migration Job runs first, with nothing to do on data of this version, then OneUptime's pods start. Once `kubectl get pods -n $NAMESPACE` shows every pod `Running` and ready, `helm test $RELEASE -n $NAMESPACE --logs` asks OneUptime what is wrong with itself. Sign in with an account of the Docker Compose server, find your monitors, and open **OneUptime Health** in the Admin Dashboard.

### Point DNS at the cluster

Point `HOST`'s DNS record at the cluster's ingress. The chart's probe, `probes.one`, has `GLOBAL_PROBE_1_KEY` as its key: it is the Docker Compose server's `probe-1`, monitors and all. Keep the Docker Compose server stopped, with its volumes, until the cluster has run as you expect for a few days.
:::

## Kubernetes to Kubernetes

Run each command with `kubectl` and `helm` on the cluster its step names: `kubectl config use-context` switches both. Set these first:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Copy the values and keys

On the old cluster, save the release's values, and print the keys and passwords the chart made:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Set each key it prints in `values.yaml`, under its name in the chart:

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

Keys you keep in Secrets of your own, named by `existingSecret` or `externalSecrets` values, stay there: create those Secrets on the new cluster too. `values.yaml` now holds your keys: keep it as safe as they are.

### Install the same version on the new cluster

`helm list -n $NAMESPACE` on the old cluster shows the chart the release runs, such as `oneuptime-18.4.0`. Install that version on the new cluster, with OneUptime's own pods off for now:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Stop the old cluster and back it up

On the old cluster, stop OneUptime's pods, keeping its databases running:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Dump PostgreSQL in its pod, copy the dump out, and check that the copy is the same:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

Then have ClickHouse back itself up, and copy that out:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

The `BACKUP` prints its id and `BACKUP_CREATED`. To leave your telemetry behind, skip it.

### Restore on the new cluster

On the new cluster, restore PostgreSQL and ClickHouse with the commands of [Restore PostgreSQL on Kubernetes](#restore-postgresql-on-kubernetes) and [Restore ClickHouse on Kubernetes](#restore-clickhouse-on-kubernetes), with `DUMP=oneuptime-move.dump`.

### Start OneUptime on the new cluster

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Check it as in [Start OneUptime on Kubernetes](#start-oneuptime-on-kubernetes).

### Point DNS at the new cluster

Point `HOST`'s DNS record at the new cluster's ingress. The probes have their old keys, so they are the old cluster's, monitors and all. Keep the old release stopped, with its volumes, until the new cluster has run as you expect for a few days.
:::

## Onto a managed PostgreSQL

Move OneUptime's PostgreSQL to one your cloud provider runs, such as Amazon RDS, Google Cloud SQL or Azure Database for PostgreSQL. OneUptime, ClickHouse and the keys stay where they are.

:::steps
### Create the database

Create a user for OneUptime on the managed PostgreSQL, and a database it owns. The user may also create databases: `npm run restore` restores into a new database, then renames it.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

On Docker Compose, use the major version your install runs, `POSTGRES_VERSION` in `config.env` (17 on a new install, 15 when it is not set): `npm run backup` dumps with that version's `pg_dump`, which cannot dump a newer server.

### Stop OneUptime and back up PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Stop OneUptime's pods and dump PostgreSQL in its pod, as [Stop the old cluster and back it up](#stop-the-old-cluster-and-back-it-up) does, without copying the dump out. `VERSION` is the chart version the release runs, which `helm list -n $NAMESPACE` shows.
:::

### Point OneUptime at the managed PostgreSQL

:::tabs
@tab Docker Compose
Set these in `config.env`, with your database's address. The `DATABASE_BACKUP_*` settings keep the nightly backup on it, and the `DATABASE_RESTORE_*` settings are where the next step restores to:

```ini title="config.env"
DATABASE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_PORT=5432
DATABASE_USERNAME=oneuptime
DATABASE_PASSWORD=<password>
DATABASE_NAME=oneuptimedb
DATABASE_BACKUP_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_BACKUP_PORT=5432
DATABASE_BACKUP_USERNAME=oneuptime
DATABASE_BACKUP_NAME=oneuptimedb
DATABASE_RESTORE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_RESTORE_PORT=5432
DATABASE_RESTORE_USERNAME=oneuptime
DATABASE_RESTORE_NAME=oneuptimedb
```

When your provider asks for TLS, set `DATABASE_SSL_ENABLED=true` and `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, so that OneUptime checks the database's certificate. Put the CA that signed it in `DATABASE_SSL_CA` unless a public CA did, as for Azure Database for PostgreSQL: Amazon RDS and Google Cloud SQL have their own ([the CA each provider needs](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Set `DATABASE_SSL_CERT` and `DATABASE_SSL_KEY` only when it asks for a client certificate.
@tab Kubernetes
Turn the chart's PostgreSQL off, and name yours, in the `values.yaml` the release runs with:

```yaml title="values.yaml"
postgresql:
  enabled: false
externalPostgres:
  host: oneuptime.abc123.eu-west-1.rds.amazonaws.com
  port: 5432
  username: oneuptime
  password: <password>
  database: oneuptimedb
```

When your provider asks for TLS, set `externalPostgres.ssl.enabled: true` and `externalPostgres.ssl.verify: true`, so that OneUptime checks the database's certificate, with the CA that signed it in `externalPostgres.ssl.ca` unless a public CA did ([the CA each provider needs](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Set `externalPostgres.ssl.cert` and `externalPostgres.ssl.key` only when it asks for a client certificate.
:::

### Restore into the managed PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
The restore takes the newest backup, the one you just made, into a new database on the managed PostgreSQL, and puts it in place of the empty one. `npm start` then starts OneUptime on it.
@tab Kubernetes
Restore the dump from the PostgreSQL pod into the managed PostgreSQL, which the pod has to reach:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Then start OneUptime with the new values:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### Check OneUptime on the managed PostgreSQL

Sign in, find your monitors, and open **OneUptime Health** in the Admin Dashboard. The bundled PostgreSQL's data stays where it was: on Docker Compose in the `postgres` volume, which the `postgres` container keeps running on, and on Kubernetes in the `PersistentVolumeClaim` of `$RELEASE-postgresql`. Delete it once OneUptime has run on the managed one as you expect for a few days.
:::

## Settings and chart values

`npm run export-helm-values` gives the chart a value for every `config.env` setting that has one, and names the others. The ones a move needs most:

| `config.env` | The chart's value |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, or `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, or `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, or `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| `APP_TAG` of the Enterprise Edition, or `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| A setting OneUptime reads that the chart has no value for, such as `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

With `DATABASE_HOST`, `CLICKHOUSE_HOST` or `VALKEY_HOST` naming a server of your own, the chart's own one is turned off: `postgresql.enabled`, `clickhouse.enabled` or `valkey.enabled` is `false`. The chart's version picks the images, so `APP_TAG`'s version is the `--version` you install.

## Troubleshooting

:::details RESTORE says a table already contains some data
OneUptime started on the new ClickHouse before the restore, and wrote to it. Stop OneUptime again, keeping the databases running, then delete the new installation's ClickHouse database, which holds nothing of yours yet, and restore again. On Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

On Kubernetes, send the same line to `clickhouse-client` in the ClickHouse pod, as the restore does.
:::

:::details RESTORE says Permission denied
The copy of the backup belongs to the user who copied it, and ClickHouse cannot read it. Run the `chown` line of the restore again, then the restore.
:::

:::details The backup says the File backup already exists
An earlier try left its backup in ClickHouse's volume. Delete it, then back up again. On Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

On Kubernetes, run `rm -rf /var/lib/clickhouse/backups/move` in the ClickHouse pod.
:::

:::details pg_restore stops because something already exists
OneUptime started on the chart's database before the restore, and created its tables. On the new installation, where the database holds nothing of yours yet, delete it, create it again, and restore again:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime does not start: ENCRYPTION_SECRET is not the key
The new installation has another `ENCRYPTION_SECRET` than the one your data was encrypted with. Set the old one, as [When ENCRYPTION_SECRET does not match the database](/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database) says, and start OneUptime again.
:::

## Next steps

:::cards
- [Backups](/docs/installation/backups): The Enterprise Edition's scheduled backups, which move an installation too.
- [Kubernetes and Helm](/docs/installation/kubernetes): Run OneUptime on your own cluster.
- [Secrets](/docs/self-hosted/secrets): Every key an installation has, and what changing it breaks.
:::
