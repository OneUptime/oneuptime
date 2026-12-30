# Disaster Recovery

What you lose with a disk, a volume or a whole server, how much data each way of backing up can lose, how long a restore takes, and how to check that your backups restore before you need them. The commands are those of OneUptime 18.4, its scripts and its Helm chart.

:::cards
- [What each volume holds](#what-each-volume-holds): What losing it costs, how to recover, and whether OneUptime tells you.
- [How much a backup can lose](#how-much-a-backup-can-lose): The recovery point and an indicative recovery time of each way to back up.
- [Rehearse a restore](#rehearse-a-restore): Restore a backup where it replaces nothing, check it, and time it.
- [Keep these off the server](#keep-these-off-the-server): The backups, the keys and the license.
- [When to turn on VALKEY_APPEND_ONLY](#when-to-turn-on-valkey_append_only): Rarely, and only where a Valkey runs. A restart of it loses no queued work.
:::

## What each volume holds

OneUptime keeps its data in two datastores. PostgreSQL holds everything you set up: lose it without a backup, and you start again from nothing. ClickHouse holds the telemetry, which OneUptime can run without. Where a Valkey runs too, as on Kubernetes, it holds caches, counts and locks, which OneUptime makes again.

### Volumes on Docker Compose

Docker Compose keeps each datastore in a Docker volume named after the project: `oneuptime_` and the volume's name, unless you changed `COMPOSE_PROJECT_NAME`. `docker volume ls` lists them.

| Volume | What it holds | What losing it costs | How to recover | Does OneUptime tell you? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Everything you set up: projects, monitors, incidents, on-call policies, status pages, users, uploaded files, and the server's own settings. | Everything. OneUptime starts again as a new server, with no accounts. | Restore the last backup with `npm run restore` (see [Back up and restore](/docs/installation/docker-compose#back-up-and-restore)), or the Enterprise Edition's (see [Restore a backup](/docs/installation/backups#restore-a-backup)). | No: it shows its sign-up page, as a new server does. While PostgreSQL does not answer, **OneUptime Health** lists **PostgreSQL** (`postgres`). |
| `oneuptime_postgres-17` | PostgreSQL 17's data, once `npm run upgrade-postgres` has moved there everything `oneuptime_postgres` held: `config.env` then says `POSTGRES_VOLUME=postgres-17`. | Everything, as losing `oneuptime_postgres` would before the move. Until you remove `oneuptime_postgres`, it keeps the data from before the move, without what was written since. | Restore the last backup with `npm run restore`, as for `oneuptime_postgres`. | No, as for `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Logs, metrics, traces, exceptions and monitor logs, and ClickHouse Keeper's records of the tables, which ClickHouse needs to write to them. | The telemetry history. OneUptime creates empty tables when it starts, and keeps new telemetry from then on. | Restore a ClickHouse backup (see [Restore ClickHouse on the new server](/docs/installation/move#restore-clickhouse-on-the-new-server)), or start with empty tables. | No. While ClickHouse does not answer: **ClickHouse** (`clickhouse`). When its disk fills: **ClickHouse disk** (`clickhouse-disk`). |
| `oneuptime_valkey` | Nothing, unless a Valkey runs, with `ha` in `COMPOSE_PROFILES`, and `VALKEY_APPEND_ONLY=yes`: then OneUptime's cache. | At most counters, such as those of the rate limits: the jobs waiting to run, and all else that must not be lost, are in PostgreSQL. | Nothing to restore. OneUptime fills its cache again. | No. While Valkey does not answer: **Valkey** (`valkey`). When it cannot write to the volume: **Valkey persistence** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | ClamAV's malware signatures, when `COMPOSE_PROFILES=clamav` runs it. | A new download of the signatures. Uploads are refused until ClamAV answers. | Nothing to restore: ClamAV downloads them when it starts. | No. |
| `oneuptime_sip-voice-gateway-voices` | The Piper voices placed in it for the SIP Voice Gateway, when `COMPOSE_PROFILES=sip-voice-gateway` runs it. | Those voices. The gateway speaks its calls with eSpeak-NG, which its image holds, until they are placed in it again. | Place the Piper `.onnx` files and their `.onnx.json` files in it again (see [Air-Gapped SMS and Calls](/docs/self-hosted/air-gapped-sms-and-calls)). | No. |
| `oneuptime_telemetry-wal` | The logs, metrics and traces the app accepted and has not yet written to ClickHouse, each app container's in a folder of its own. It is empty but for the time ClickHouse is away or busy. | That telemetry, though its senders were told it was received. While ClickHouse answers, nothing: the app writes what it accepts to ClickHouse within seconds. | Nothing to restore: Docker makes the volume again at the next `npm start`. A container that starts writes to ClickHouse what the containers that stopped left in it. | No. While ClickHouse does not answer: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | The key by which `probe-1` and `browser-runner` know each other, made anew at each start. | Nothing. | Nothing to restore. | No. |

Without Valkey, the `app` keeps in its own memory what Valkey would hold. It writes that to PostgreSQL when it stops, so restarting or updating OneUptime loses nothing. When it is killed or its server fails, everyone it was about to page is still paged: only the last seconds of a few counts are lost, and somebody who was signing in at that moment starts again. When you give OneUptime a Valkey later, or turn it off again, what was counted moves along, and what must not be lost stays in PostgreSQL.

Two things in the `oneuptime` folder matter as much:

- **`config.env`** holds `ENCRYPTION_SECRET` and the other keys, unless OneUptime reads one from a file, such as the one `ENCRYPTION_SECRET_FILE` names: that file matters as much. OneUptime does not start on a database encrypted with another `ENCRYPTION_SECRET`, and its log and `npm run doctor` say why. On a database from before OneUptime checked its key, it starts, the credentials it stores read as empty, password sign-ins fail, and **OneUptime Health** lists **Encryption secret** (`encryption-secret-mismatch`). See [Secrets](/docs/self-hosted/secrets).
- **`Backups`** holds the backups `npm run backup` makes. A disk that fails takes them with it, unless they were copied off the server.

### Volumes on Kubernetes

The chart keeps each datastore on a PersistentVolumeClaim, where `<release>` is your release's name. `kubectl get pvc -n <namespace>` lists them.

| Volume | What it holds | What losing it costs | How to recover | Does OneUptime tell you? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | The built-in PostgreSQL: everything you set up, as on Docker Compose. | Everything. OneUptime starts again as a new server, with no accounts. | Restore the last backup: your cloud's snapshot of the volume, a dump (see [Restore the built-in PostgreSQL from a dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)), or the Enterprise Edition's backup (see [Restore a backup](/docs/installation/backups#restore-a-backup)). | No, as on Docker Compose. While PostgreSQL does not answer: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | The built-in ClickHouse: the telemetry, and its Keeper's records of the tables. | The telemetry history. | Restore a ClickHouse backup: the Enterprise Edition's, or ClickHouse's own (see [Restore ClickHouse on Kubernetes](/docs/installation/move#restore-clickhouse-on-kubernetes)). Or start with empty tables, which the migrate Job creates at the next `helm upgrade`. | No. While ClickHouse does not answer: **ClickHouse** (`clickhouse`). When its disk fills: **ClickHouse disk** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Only with `valkey.master.persistence.enabled`: OneUptime's cache. | At most counters, such as those of the rate limits: the jobs waiting to run, and all else that must not be lost, are in PostgreSQL. | Nothing to restore. | No. While it does not answer: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | With CloudNativePG: one copy of PostgreSQL for each instance. | One: nothing, as the others hold the same data. Losing the primary's can lose the last writes the standbys had not received yet. All of them: everything. | One: CloudNativePG builds the instance again from the others. All of them: restore a volume snapshot (see [Restore the CloudNativePG cluster from a volume snapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | No. While PostgreSQL does not answer: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, one for each ClickHouse replica | With the Altinity operator: one copy of the telemetry for each replica. | One: nothing, while the other replica holds the same data. All of them: the telemetry history. | One: once the replica runs on a new volume, check that it has caught up on **OneUptime Health > ClickHouse**. All of them: as for the built-in ClickHouse. | **OneUptime Health > ClickHouse** lists a replica that is behind or missing (Enterprise Edition). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | With the Altinity operator: ClickHouse Keeper, which keeps the records of the replicated tables. | One: nothing, as the other two still agree. More than one: ClickHouse's tables can turn read-only, and new telemetry is not saved. | One: the new one catches up from the other two. More than one: once Keeper runs, run [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) on each table that is read-only. | **OneUptime Health > ClickHouse** shows the read-only replicas and the Keeper connection (Enterprise Edition). |

The keys are not on a volume: the chart keeps them in the `<release>-secrets` Secret, unless you set them in your values. `helm uninstall` leaves that Secret and the volumes in place, and deleting the namespace deletes both. Keep a copy of the keys outside the cluster: see [Keep your keys](/docs/installation/kubernetes#keep-your-keys).

The telemetry the app's and the ingest's pods accepted and have not yet written to ClickHouse is on no volume either: a Deployment's pods keep no disk. As a pod stops while ClickHouse is away, it hands those rows to another pod of its Deployment, which keeps them in its own log and writes them to ClickHouse once it can. A pod that stops with no other running, or that is stopped before it is done, loses them.

## How much a backup can lose

A restore brings back the moment its backup was taken, and loses what was written after it: the time between two backups is how much you can lose, your recovery point. How long a restore takes, your recovery time, depends on the size of the data and on your disks.

| How you back up | Recovery point: what a restore can lose | Recovery time, indicative |
| --- | --- | --- |
| `npm run backup`, every night (Docker Compose) | Up to a day: it runs at 03:00, this server's time (`BACKUP_AT`). PostgreSQL only, unless you back up ClickHouse too. When the server is lost, only the backups copied off it are left. | The copy back, the restore of PostgreSQL (below), and a few minutes to stop OneUptime and start it again. |
| The Enterprise Edition's backups | Up to the time between two backups, from an hour to a week (**How often**), and the time a backup takes. | The download of the backup from your storage, the restore of PostgreSQL (below), and the restore of ClickHouse, which copies its backup back. |
| CloudNativePG's volume snapshots (Kubernetes) | Up to the time between two snapshots: a day with the schedule in [Back up your data](/docs/installation/kubernetes#back-up-your-data). PostgreSQL only. | Usually minutes, whatever the size: the new cluster's volume is made from the snapshot. |
| Your cloud's snapshots of the volumes | Up to the time between two snapshots. | Usually minutes, whatever the size: each volume is made from its snapshot. |
| A dump of the chart's built-in PostgreSQL, taken by hand | Everything since you last took one. | The copy back, the restore of PostgreSQL (below), and the time to stop OneUptime and start it again. |

For scale, with `pg_restore` in one job, as `npm run restore` runs it, on a busy cloud server with SSD storage and PostgreSQL 15: OneUptime's 1,200 tables and their 4,900 indexes, with no rows, took a minute and a half, and a 2.5 GB table with three indexes, a 370 MB dump, took one minute. So count a few minutes, and about half a minute more for each GB of database. Tables with many indexes, and slower disks, take longer. On some clouds, a volume made from a snapshot reads slowly at first, until its data has been fetched from the snapshot. Your own numbers come from a rehearsal: see [Rehearse a restore](#rehearse-a-restore).

### No point-in-time recovery

No edition of OneUptime has point-in-time recovery. Every way above brings back the moment its backup or snapshot was taken, never a moment between two. To restore PostgreSQL to any moment, its write-ahead log has to be archived as it is written, which OneUptime does not set up:

- **A PostgreSQL of your own**, with [pgBackRest](https://pgbackrest.org) or [WAL-G](https://github.com/wal-g/wal-g) archiving its write-ahead log to storage outside its server.
- **A managed PostgreSQL**, such as Amazon RDS, Google Cloud SQL or Azure Database for PostgreSQL, which keeps point-in-time recovery for as many days as you choose. See [Onto a managed PostgreSQL](/docs/installation/move#onto-a-managed-postgresql).
- **CloudNativePG with the [Barman Cloud plugin](https://cloudnative-pg.io/plugin-barman-cloud/)**, which archives the write-ahead log to object storage. The chart does not set it up.

ClickHouse has no point-in-time recovery either: a ClickHouse backup is the moment it was taken.

### PostgreSQL and ClickHouse are backed up at different moments

`npm run backup` and the Enterprise Edition back up PostgreSQL first, then ClickHouse. The PostgreSQL backup is the moment its dump started. The ClickHouse backup starts once the dump has finished, and is each table as it was when ClickHouse read it. So ClickHouse holds a little more: the telemetry and monitor logs of the minutes the dump took: half a minute for the 2.5 GB table above. Snapshots of two volumes are as far apart as the moments they were taken, unless your storage takes them together. Docker Compose usually keeps both volumes on one disk, and a snapshot of that disk takes both at one moment.

Restored together, the two still work together: the telemetry of those minutes can name monitors, incidents or services that the restored PostgreSQL does not have. Restore PostgreSQL alone, and ClickHouse keeps the telemetry written since the backup, for monitors and services that may no longer exist.

## Rehearse a restore

Until a backup has been restored, you do not know that it can be. Restore one where it replaces nothing, check what it holds, and time it: that time is most of your recovery time. Do it once your backups run, after each major upgrade, and every few months.

### Rehearse on Docker Compose

`npm run restore` restores into a database of another name while OneUptime keeps running on its own. Run it without `--with-clickhouse`, which would replace ClickHouse's tables. Between rehearsals, `npm run backup -- --verify`, or `BACKUP_VERIFY=weekly` in `config.env`, restores the dump into a scratch PostgreSQL and says whether it restores: see [Check that a backup restores](/docs/installation/docker-compose#check-that-a-backup-restores).

:::steps
#### Point the restore at a scratch database

In `config.env`, set `DATABASE_RESTORE_NAME` to a database that does not exist:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### Restore the newest backup into it

```bash
time npm run restore
```

Before it asks, check that it names `oneuptimedb_rehearsal` as the target database. It checks that `ENCRYPTION_SECRET` in `config.env` is the key the backup was made with (with `ENCRYPTION_SECRET_FILE` set, it cannot, and says so), restores the backup into `oneuptimedb_rehearsal`, and leaves OneUptime running. To rehearse the copy that left the server, put it in the `Backups` folder first, and name it: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Check what the scratch database holds

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

The counts are those of the day the backup was made.

#### Drop the scratch database

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Then set `DATABASE_RESTORE_NAME` in `config.env` back to `oneuptimedb`, or to your `DATABASE_NAME` if you changed it.
:::

Once a year, rehearse the loss of the whole server: on another server, follow [Docker Compose to Docker Compose](/docs/installation/move#docker-compose-to-docker-compose) with only what you keep off the server.

### Rehearse the Enterprise Edition's backups

Rehearse on a staging install, never on production: a restore replaces the data of the install it runs on. Staging restores the backup from storage of its own, so it keeps its own backup settings and never backs up into your production storage. Between rehearsals, the weekly [restore drill](/docs/installation/backups#restore-drills) restores the newest backup into scratch databases beside the live ones, and Server Setup shows when one last passed.

:::steps
#### Copy a backup to storage of its own

Pick a backup on production, such as the newest in **Settings → Backups**, and copy its folder, `oneuptime/backups/<backup>/` with everything in it, from your destination to a bucket or container used for nothing else, at the same path. The staging install then reads and writes there, never in your production backups.

#### Install a staging OneUptime

Install the Enterprise Edition on another server or cluster, at the version that made the backup or a newer one, with production's `ENCRYPTION_SECRET` (see [Move OneUptime](/docs/installation/move)). A restore needs no license, so a new install in its trial restores.

#### Restore the backup on staging

In **Settings → Backups** on staging, set up the bucket of its own as the destination. The backup is listed there: restore it as [Restore a backup](/docs/installation/backups#restore-a-backup) says, and note how long it takes.

#### Check staging, then remove it

Sign in with an account from production, find your monitors, and open **OneUptime Health**: it lists no **Encryption secret** finding. The restore kept staging's own backup settings, so staging never backed up into your production storage. Uninstall it, and delete its bucket.
:::

### Rehearse on Kubernetes

- **The built-in PostgreSQL:** restore a dump into a new database beside OneUptime's, which keeps running: run steps 2 and 3 of [Restore the built-in PostgreSQL from a dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump), check the rows, then drop the new database.
- **CloudNativePG:** restore a volume snapshot into a cluster of its own, beside OneUptime's: run steps 1 and 2 of [Restore the CloudNativePG cluster from a volume snapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot), compare its data with OneUptime's, then delete that cluster: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Keep these off the server

A copy on the server's own disk is lost with that disk. Keep these somewhere else, such as another region or another cloud account:

- **The backups.** On Docker Compose, `BACKUP_OFFSITE_DESTINATION` copies each one off the server: see [Copy the backups off the server](/docs/installation/docker-compose#copy-the-backups-off-the-server). The Enterprise Edition writes its backups to storage you choose: choose storage that is not on the same server or cluster. Keep your cloud's snapshots in another region or account where your cloud allows it.
- **The keys.** On Docker Compose, `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` copies it beside each backup, encrypted with a passphrase you keep elsewhere, such as a password manager. A key OneUptime reads from a file (see [Read secrets from files](/docs/self-hosted/hardening#read-secrets-from-files)) is not in that copy: keep the file too. On Kubernetes, your values and the `<release>-secrets` Secret: see [Copy the values and keys](/docs/installation/move#copy-the-values-and-keys). Without `ENCRYPTION_SECRET`, OneUptime does not start on a restored database.
- **The backup destination.** On the Enterprise Edition, the bucket, its region or endpoint, and a key that may read it. OneUptime stores them in the database the backups restore, so a new install needs them from somewhere else to find the backups.
- **The license.** Keep your license key: a restored database brings its license back, and a new, empty one needs the key to activate. An offline license token works only on the install it was issued for. See [Licensing](/docs/self-hosted/enterprise#licensing).

### Offline Enterprise license continuity during DR

An Enterprise installation's `instanceId` lives in PostgreSQL (`GlobalConfig`), and every signed offline license token is bound to that `instanceId`:

- Cold restore (PostgreSQL backup or snapshot): restoring PostgreSQL onto a replacement server or cluster restores the original `instanceId`. The production offline license token (whether restored in PostgreSQL or mounted via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) stays valid immediately after restore.
- Warm standby (separate empty PostgreSQL database): a standby initialized from scratch generates a different `instanceId`. Give a warm standby its own offline token if it runs before failover, or point it at a replicated/restored copy of production PostgreSQL so it inherits production's `instanceId` on promotion.
- See [Declarative GitOps offline licensing](/docs/self-hosted/enterprise#declarative-gitops-offline-licensing) for Kubernetes Secret rotation and non-production tokens.

## When to turn on VALKEY_APPEND_ONLY

Rarely, and only where a Valkey runs: on Kubernetes, or on Docker Compose with `ha` in `COMPOSE_PROFILES`. Without one, the setting does nothing. Valkey holds OneUptime's cache, and short-lived counters and locks. As it ships, it keeps nothing on disk, so a restart of it, by a reboot, an update of its image or a crash, empties it, and OneUptime fills it again as it goes. The jobs waiting to run are in PostgreSQL, so none is lost.

Turn it on to keep the counters, such as those of the rate limits, across a restart. On Docker Compose, set it in `config.env`, then run `npm start`:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Valkey then writes an append-only file to its volume, at most a second behind, which takes disk space up to about `VALKEY_MAX_MEMORY`, and memory for the copy it makes when it rewrites the file. On Kubernetes, `valkey.master.persistence.enabled: true` does the same.

When Valkey cannot write its file, **OneUptime Health** lists **Valkey persistence** (`valkey-persistence-failed`).

## Next steps

:::cards
- [Back up and restore](/docs/installation/docker-compose#back-up-and-restore): `npm run backup` and `npm run restore` on Docker Compose.
- [Backups](/docs/installation/backups): The Enterprise Edition's backups, on a schedule, to storage you own.
- [Move OneUptime](/docs/installation/move): Restore an installation on a new server or cluster.
:::
