# Upgrading

Upgrade a self-hosted OneUptime — Docker Compose, or Kubernetes with Helm — to a newer release. Follow the procedure below, and read the notes for every major version between the one you run and the one you are moving to.

:::cards
- [How to upgrade](#how-to-upgrade): The procedure, for Docker Compose and Kubernetes.
- [Notes for each version](#find-the-notes-for-your-version): What each major version asks of you, at a glance.
- [Community and Enterprise Edition images](#community-and-enterprise-edition-images): Which image to run from 14 on.
- [Upgrading from OneUptime 18 → 19](#upgrading-from-oneuptime-18-19): The newest major version.
:::

## How to upgrade

Three rules keep an upgrade safe:

- **Upgrade one major version at a time** (for example 6 → 7 → 8). Do not skip a major version.
- **Skip minor and patch releases as you like** (for example 8.1 → 8.4), as long as you follow their release notes.
- **Back up before every upgrade**, and [check that you can restore the backup](/docs/installation/disaster-recovery#rehearse-a-restore).

```mermaid title="Upgrade one major version at a time"
flowchart TB
    Find["Find your version"] --> Backup["Back up your data"]
    Backup --> Read["Read the next version's notes"]
    Read --> Upgrade["Upgrade to that version"]
    Upgrade --> Check["Check the new version"]
    Check --> Target{"Reached your target?"}
    Target -->|No| Backup
    Target -->|Yes| Done["Done"]
```

:::steps
### Find your current version

As a master admin, open the edition label in the Admin Dashboard's header: **This installation** shows the version you run. The instance also reports it at `/version`:

```bash
curl http://localhost/version
```

Replace `http://localhost` with your instance's address. The answer is JSON, such as `{"version":"14.0.22","commit":"..."}`.

### Back up your data

Back up PostgreSQL, and ClickHouse if you need its telemetry. On Docker Compose, see [Back up and restore](/docs/installation/docker-compose#back-up-and-restore). On Kubernetes, use your volume snapshots or the chart's CloudNativePG backups.

### Read the notes for the next major version

Find them in [the table below](#find-the-notes-for-your-version), and do what they ask before you upgrade: some steps, such as renaming Helm values, have to happen first.

Minor releases carry breaking changes too: [Breaking changes between releases](#breaking-changes-between-releases) says where OneUptime lists the ones between the release you run and the one you are moving to.

### Run the upgrade

:::tabs
@tab Docker Compose
```bash
git checkout release
npm run update
```
`npm run update` adds new settings to your `config.env` without changing yours, each under the comment from `config.example.env` that explains it, and prints their names. It pulls the new images and starts the new release. The one that runs goes on serving until the new one is ready. It updates this folder's files too, once it has checked the version that runs: when the update would skip a major version, it stops before it changes anything and prints the command for each major version in turn. When the pull fails, it says so under Docker's error: the release that ran still runs, and this folder's files and `config.env` are the new release's. Once Docker can pull, run `npm run update` again. On releases before 18.1.0, `npm run update` did not check for skipped major versions (and before 14.0.89 it ran `git pull` and started the newest release without merging `config.env`), so run `git pull` first to use the new release's check and upgrade one major version at a time.
@tab Kubernetes
```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
Use your own release name and values file. The chart runs the database migrations in a Job of its own before the new pods serve traffic. `helm upgrade` refuses an upgrade that skips a major version, and so does the migration Job: take the latest chart of each major version in turn, with `--version`. To skip one anyway, with a backup you have checked, set `migrate.allowMajorSkip: true` for that upgrade.
:::

### Check the new version

On Docker Compose, `npm run update` ends with **OneUptime is up!** On Kubernetes, wait until every pod is `Running` and ready:

```bash
kubectl get pods -n <namespace>
```

Then check your version again, as in the first step. If you have not reached your target version yet, go back to [Back up your data](#back-up-your-data) and take the next major version.

If an older version runs again later - a rollback, or an old `APP_TAG` left in `config.env` - **Admin Dashboard → OneUptime Health** says the database was migrated by a newer version: how many migrations the older version does not know and, where the newer version recorded it, which version ran and since when. If the release notes say that rollback is safe, nothing needs doing. Otherwise run the newer version again, or restore the backup you took before the upgrade.
:::

### Run the migrations again

A new version brings your database up to date with migrations. When one fails, or they do not finish, **Admin Dashboard → OneUptime Health** says so, with the error. Fix what the error names, then run the migrations again:

:::tabs
@tab Docker Compose
`npm start` runs the migrations before the new version starts. When one fails, it stops with the error, and the version that ran before goes on serving: fix what the error names, then run `npm start` again. When nothing served before, the app runs them as it starts. Read its log, then restart OneUptime:
```bash
npm run logs -- app
npm stop
npm start
```
@tab Kubernetes
A Job of the chart's runs the migrations, once for each `helm upgrade`, so restarting the pods does not run them again. Read the Job's log, delete the Job, and upgrade the release again with the values and the chart version it runs:
```bash
kubectl logs -n <namespace> -l app=<release>-migrate --prefix --tail=-1
kubectl delete job -n <namespace> -l app=<release>-migrate
helm upgrade <release> oneuptime/oneuptime -n <namespace> --version <chart version> --reset-then-reuse-values
```
`helm list -n <namespace>` shows the release and its chart, such as `oneuptime-18.4.0` for version `18.4.0`. Under Argo CD, delete the Job and sync. With `migrate.enabled: false` the pods run the migrations as they start: restart them instead.
:::

### Upgrade with one command

On Docker Compose, `npm run upgrade` runs the whole upgrade, a step at a time, and stops at the first step that fails, saying what it left as it was:

1. **It checks before it changes anything**: the version that runs and the one it goes to, a skipped major version, room on the disk for the new images, the breaking changes between the two versions (at a terminal, it asks whether to go on), and `npm run doctor`. Each thing `npm run doctor` says to fix stops the upgrade, named. To upgrade with what it found, run `ONEUPTIME_UPGRADE_ACCEPT_FINDINGS=true npm run upgrade`. It also says how many database migrations the new version applies.
2. **It backs up PostgreSQL**: with the Enterprise Edition's backups set up, the app that runs takes the backup, as in [The backup taken before an upgrade](#the-backup-taken-before-an-upgrade); otherwise `npm run backup` runs. `ONEUPTIME_SKIP_BACKUP=true` leaves the backup out.
3. **It moves this folder to the new version**, as `npm run update` does, and pulls the new images, or loads them from the release bundle `ONEUPTIME_UPDATE_BUNDLE` names.
4. **It applies the new version's migrations** in a container of their own, while the version that runs still serves, status pages too.
5. **It starts the new version beside the one that runs.** Once the new one is ready, it takes over, the old one stops, and `npm start` checks what started. OneUptime does not answer for about two seconds in between, while Docker replaces the ingress. If the new version does not get ready, the old one keeps serving, and the upgrade stops and says why.
6. **It runs `npm run doctor` again**, says what came and what went since the upgrade, and how to go back (`npm run rollback`) when something to fix came with the new version.

```bash
npm run upgrade
```

`npm run update`, and `docker compose pull` followed by `npm start`, still work, and start the new version the same way. The second app needs 512 MB of free memory for about a minute. With less, `npm start` says so, the old version stops first, and OneUptime does not answer until the new one is ready.

### The upgrade report

Each upgrade leaves a report in **Admin Dashboard → OneUptime Health → Health log**, whichever way it ran, 15 minutes after the new version started. It gives the version it came from and the one it went to, and how long it took: from the backup taken before it, or the start of its migrations, to the new version starting. It lists the database migrations the new version applied, and the findings of OneUptime Health that came or went since the upgrade. Master admins get it by email too. Going back to an older version leaves a report as well.

### Find the notes for your version

| Upgrade | What you must do |
| --- | --- |
| [18 → 19](#upgrading-from-oneuptime-18-19) | Start a browser runner beside a probe of your own that checks synthetic monitors, check that a connection pooler of yours keeps prepared statements, change the command your Kubernetes backups report with, and let your probes in by their new name. Make the files you give a probe readable by its user. Compare daily ingestion budgets with Telemetry Usage. |
| [17 → 18](#upgrading-from-oneuptime-17-18) | Let a probe that runs synthetic monitors of apps inside your network reach private addresses. Change an OpenID Connect provider that says addresses are not verified. Give the API keys, Terraform configurations and workflows that write runbooks, code repositories, Runners or the project's secrets the permissions these take now. |
| [16 → 17](#upgrading-from-oneuptime-16-17) | In API scripts, move a row with its move request instead of writing its `order`, and add one in the middle of a list by creating it, then moving it. Terraform and OpenTofu need no change. |
| [15 → 16](#upgrading-from-oneuptime-15-16) | Upgrade the Terraform provider with the server, and take the SCIM bearer tokens, webhook addresses and SNMP credentials 16 no longer gives out of API reads. Update your Runners. Replace every server of 15 soon, and roll back only within a day. |
| [14 → 15](#upgrading-from-oneuptime-14-15) | Copy the master API key first if you read it from the Admin Dashboard. Upgrade the Terraform provider with the server, and take the credentials 15 no longer gives out of API reads. Behind a proxy, let it reach your identity provider, calendars, MCP servers and backup storage. Check Incoming Request monitors that receive plain text. Replace every server of 14 soon. |
| [13 → 14](#upgrading-from-oneuptime-13-14) | Pick an edition. Docker Compose installs that set `IS_ENTERPRISE_EDITION=true` move to `APP_TAG=enterprise-release`. Activate a license on the Enterprise Edition. Re-save IPv6 Ping, Port and SSL monitors. AI code fixes move to the global Runner: keep it on, and on Helm move `runner.keda` to `globalRunner.keda`. |
| [12 → 13](#upgrading-from-oneuptime-12-13) | Usually nothing: Redis becomes Valkey, and the old setting names keep working. Running Docker Compose by hand? Add `--remove-orphans`. Using a cache of your own? Read [If you run your own cache](#if-you-run-your-own-cache). |
| [11 → 12](#upgrading-from-oneuptime-11-12) | Redeploy Runbook Agents as Runners. On Docker Compose, set `ONEUPTIME_RUNNER_KEY`. On Helm, rename `aiAgent:` to `runner:`. Re-grant Runner permissions that API keys held directly. |
| [10 → 11](#upgrading-from-oneuptime-10-11) | SCIM and team compliance settings need the Enterprise Edition. To keep your telemetry history, rename the old ClickHouse tables before you upgrade. |
| [9 → 10](#upgrading-from-oneuptime-9-10) | Nothing. |
| [8 → 9](#upgrading-from-oneuptime-8-9) | On Helm, remove `oneuptimeIngress` overrides from your values. |
| [7 → 8](#upgrading-from-oneuptime-7-8) | On Helm, move to the new values structure for Postgres, Redis and ClickHouse. Back up first. |

### Breaking changes between releases

A minor release can carry breaking changes too, not only a major version. Each release's notes list them under Breaking changes, and each title says what to do. Before you upgrade, read the ones between the release you run and the one you are moving to. OneUptime lists them, newest release first:

| Where | When | Read from |
| --- | --- | --- |
| `npm run update` | Before it backs anything up, pulls an image or moves this folder's files. At a terminal it asks whether to go on, and `n` stops it with nothing changed. With nobody at the terminal, it goes on. | The list the release it updates to ships |
| The edition label and OneUptime Health, in the Admin Dashboard | While a newer release is out | Each release's notes on GitHub, as the daily [update check](/docs/self-hosted/update-checks) reads them |

`npm run update` needs no route to GitHub. When you upgrade with Helm, or update from a release that does not print this list, read the notes of each release in between on [GitHub](https://github.com/OneUptime/oneuptime/releases).

### Settings whose default changed

Your `config.env` began as a copy of `config.example.env`, so it holds the defaults of the release you installed. When a later release changes a default on purpose, `npm run update` keeps the values you set, and does what this table says with a setting still at the old default: it sets the new default or, where the new default changes what OneUptime does, says so and leaves the setting. Either way it prints the setting, its old and new values and why. Above a setting it changes, it writes a comment that says so, and it changes that setting only once. It never changes a value no release shipped. `npm run doctor` lists every setting still at an old default.

| Setting | Old default | New default | Why | What `npm run update` does |
| --- | --- | --- | --- | --- |
| `TELEMETRY_WAIT_FOR_ASYNC_INSERT` | `false`, up to 18.0.0 | `true` | ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost. | Sets the new default |
| `LOG_LEVEL` | `ERROR`, up to 18.4.0 | `INFO` | OneUptime's warnings reach its log too, such as telemetry it could not store. | Sets the new default |
| `VAPID_SUBJECT` | `mailto:support@oneuptime.com`, up to 18.4.0 | empty | Empty, the push services that deliver browser notifications are given your server's own address, `https://` and `HOST`, to reach you on. | Sets the new default |
| `DATABASE_BACKUP_PASSWORD`, `DATABASE_RESTORE_PASSWORD` | `${DATABASE_PASSWORD}`, up to 18.0.0 | empty | Empty, `backup.sh` and `restore.sh` use `DATABASE_PASSWORD`. | Sets the new default |
| `SESSION_REPLAY_ENABLED_BY_DEFAULT` | `true`, up to 18.0.0 | `false` | Session replay is off for every project until you turn it on, so recordings cannot fill ClickHouse's disk first. | Says so, and leaves it |
| `DATABASE_BACKUP_DIRECTORY`, `DATABASE_RESTORE_DIRECTORY` | `/Backups`, up to 18.0.0 | `./Backups` | `./Backups` is the `Backups` folder beside `config.env`, which `/Backups` also means unless a folder `/Backups` exists at the server's root. | Says so, and leaves them |
| `DATABASE_RESTORE_FILENAME` | `db-31.backup`, up to 18.4.0 | empty | Empty, `npm run restore` restores the newest backup, and shows when it was made before it asks. | Sets the new default |
| `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` | `4` and `1610612736`, up to 18.4.0 | empty | `probe-1` fits its synthetic checks to its memory limit, which `npm start` gives it on a server with less than 16 GB while both are empty. | Says so, and leaves them |
| `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY` | `4`, up to 18.4.0 | empty | `probe-2` fits its synthetic checks to a memory limit you give it, and without one runs as before. | Sets the new default |
| `DATABASE_SSL_REJECT_UNAUTHORIZED` | `false`, up to 18.4.0 | `true` | Over TLS, OneUptime accepts only a certificate signed for `DATABASE_HOST` by the CA in `DATABASE_SSL_CA`, or by a public CA. | Sets the new default, unless `config.env` turns on TLS to PostgreSQL: then says so, and leaves it |
| `VALKEY_HOST`, or its older name `REDIS_HOST` | `valkey`, up to 18.7.6, or `redis`, up to 12.0.34 | empty | Empty runs single-node in-process cache and pub/sub without a Valkey container; set `COMPOSE_PROFILES=ha` and `VALKEY_HOST=valkey` for multi-replica HA. | Sets the new default, unless `config.env` runs a Compose HA or scale profile that starts Valkey, or names a tier on another server that shares it (`ONEUPTIME_TIERS_ON_OTHER_HOSTS`): then says so, and leaves it. While a release before 19.0.0 runs, says so and leaves it for that update, as its queued jobs are in that Valkey |

The standalone quickstart has no `npm run update`: [its update](/docs/installation/docker-compose#update-the-quickstart) downloads its file again, which brings each new default for every setting its `.env` leaves out, and says nothing first. So once a quickstart whose `.env` points it at a PostgreSQL of yours over TLS runs a release after 18.4.0, OneUptime checks the database's certificate, and does not connect when it does not pass. Before you update it, put the CA that signed the certificate in `DATABASE_SSL_CA` in `.env`, unless a public CA did, or set `DATABASE_SSL_REJECT_UNAUTHORIZED=false` there to connect without checking it, as before.

To keep an old default, name its setting in `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env`, with a comma between two, as in `ONEUPTIME_KEEP_OLD_DEFAULTS=SESSION_REPLAY_ENABLED_BY_DEFAULT,LOG_LEVEL`, or set it to `true` to keep every one. `npm run update` then leaves those settings, and `npm run doctor` no longer lists them. To keep every one for a single update, run `ONEUPTIME_KEEP_OLD_DEFAULTS=true npm run update`.

OneUptime Health warns while OneUptime runs with `TELEMETRY_WAIT_FOR_ASYNC_INSERT` set to `false`, kept or not. On Kubernetes, the chart's defaults apply to what your values file leaves out, but a values file copied from the chart before 18.1.0 holds `telemetryWaitForAsyncInsert: false`: set it to `true`, or remove it, and run `helm upgrade`.

### Datastore versions

OneUptime runs a PostgreSQL, a ClickHouse and a Valkey of its own, unless you point it at yours. When a release moves one of them to another version, the top of its release notes says so, with the old version and the new one. The images are `postgres`, or `ghcr.io/cloudnative-pg/postgresql` with CloudNativePG, `clickhouse/clickhouse-server`, and `valkey/valkey`, which took the place of `redis` in 13.0.0. These releases moved one:

| Release | Datastore | Install | From | To |
| --- | --- | --- | --- | --- |
| 19.1.0 | ClickHouse | Docker Compose and Helm | `26.7.38.18` | `26.8.80.15` |
| 18.1.0 | PostgreSQL | Helm | `latest` | `15` |
| 18.1.0 | PostgreSQL | Helm with CloudNativePG | `latest` | `17` |
| 17.1.0 | ClickHouse | Docker Compose and Helm | `26.7` | `26.7.38.18` |
| 13.0.0 | Valkey | Docker Compose | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| 13.0.0 | Valkey | Helm | `redis:alpine` | `valkey/valkey:9.1-alpine` |
| 11.6.1 | ClickHouse | Docker Compose | `25.7` | `26.7` |
| 11.6.1 | ClickHouse | Helm | `latest` | `26.7` |
| 11.0.2 | Redis | Helm | `redis:latest` | `redis:alpine` |
| 8.0.5438 | ClickHouse | Docker Compose | `23.7` | `25.7` |
| 8.0.5124 | PostgreSQL, ClickHouse and Redis | Helm | Bitnami's charts | `latest` |
| 7.0.738 | PostgreSQL | Docker Compose | `latest` | `15` |
| 7.0.452 | ClickHouse | Docker Compose | `23.2` | `23.7` |
| 7.0.452 | Redis | Docker Compose | `redis:7.0.3` | `redis:7.0.12` |

On Helm, the Altinity operator's ClickHouse moves with the chart's own: it ran `latest` from 10.5.36, which brought it, until 11.6.1. CloudNativePG came in 10.5.36 too, at `latest`.

What a move means for an upgrade, and for going back:

- PostgreSQL does not start on data that another major version made, older or newer. Moving its major version takes a dump and a restore, which no release does for you, so going back across such a move takes the backup from before it. Docker Compose has run 15 since 7.0.738.
- ClickHouse reads what an older ClickHouse wrote, but an older one may not read what a newer one wrote. Going back across a move to a newer version, as from 11.6.1 to a release before it, can take the ClickHouse backup from before the upgrade. Going back from `26.7.38.18` to `26.7` stays within one version, and going back from `26.8.80.15` to `26.7.38.18` works: the older one reads all that the newer one wrote.
- Valkey holds cached values and, in releases before 19.0.0, the job queues, not records, and starts empty when its engine changes, as [Upgrading from OneUptime 12 → 13](#upgrading-from-oneuptime-12-13) describes. Going back to an older engine costs the jobs it held, nothing more.

`npm run rollback` and `helm rollback` take the datastore images back with the rest, so going back across a row of the table starts the older image on the data the newer one left.

#### PostgreSQL on Helm before 18.1.0

Until 18.1.0, the chart ran `postgres:latest`, and `ghcr.io/cloudnative-pg/postgresql:latest` with CloudNativePG, so the data of an install is in the format of the PostgreSQL that was newest when the install began: 17 or newer for one that began with 8.0.5124 or later. 18.1.0 names 15, and 17 with CloudNativePG, and PostgreSQL does not start on data a newer major version made. Before you upgrade an install that ran `latest` to 18.1.0 or later, read the major version of its data:

```bash
kubectl exec -n <namespace> my-oneuptime-postgresql-0 -c postgresql -- cat /var/lib/postgresql/data/data/PG_VERSION
```

If it is not `15`, keep that version in your values file, as in:

```yaml
postgresql:
  image:
    tag: "17"
```

If you upgraded first, the PostgreSQL pod stops in `Init:Error` before PostgreSQL starts, and `kubectl logs -n <namespace> my-oneuptime-postgresql-0 -c check-data-version` names the tag to set: set it and run `helm upgrade` again. Nothing in the data changes.

With CloudNativePG, `SHOW server_version;` in `psql` on the cluster's primary names the version, and `postgresOperator.cnpg.imageName` keeps it, as in `ghcr.io/cloudnative-pg/postgresql:18`: `helm upgrade` refuses an older one, names the image to keep, and changes nothing.

#### Your own datastores

An external PostgreSQL, ClickHouse or Valkey, one OneUptime connects to instead of its own (`externalPostgres`, `externalClickhouse` and `externalValkey` on Helm), does not move with OneUptime. Run the versions the newest rows of the table name: PostgreSQL 15 or newer, ClickHouse `26.8.80.15` or a later 26.8, and Valkey 9.1, or a Redis or a managed cache as [If you run your own cache](#if-you-run-your-own-cache) describes. When an upgrade moves a bundled datastore, move yours before you upgrade.

#### Supported versions

OneUptime Health compares the version each datastore says it runs with the versions OneUptime runs on, for OneUptime's own datastores and yours alike:

| Datastore | Oldest OneUptime runs on | Newest tested | A new install runs |
| --- | --- | --- | --- |
| PostgreSQL | 15 | 17 | 17 |
| ClickHouse | 26.7 | 26.8 | 26.8 |
| Valkey | 7.2 | 9.1 | 9.1 |

- A version older than the oldest is something to fix: OneUptime Health names it and the oldest one OneUptime runs on.
- From six months before a version's end of life, the day its project stops fixing it, OneUptime Health warns, with that day and the version to move to, and it warns after that day too. PostgreSQL 15 reaches its end of life on 11 November 2027, 16 on 9 November 2028 and 17 on 8 November 2029, as [PostgreSQL's versioning policy](https://www.postgresql.org/support/versioning/) says. ClickHouse stopped fixing 26.7 on 24 October 2026: [its security policy](https://github.com/ClickHouse/ClickHouse/blob/master/SECURITY.md) lists the versions it fixes.
- A version newer than the newest tested is worth knowing, nothing to fix: OneUptime works on it as far as anyone knows.

A Redis or a managed cache in Valkey's place says no Valkey version, and OneUptime Health says nothing of it.

To move PostgreSQL to a newer major version, which takes a dump and a restore:

- On Docker Compose, `npm run upgrade-postgres` moves OneUptime's own PostgreSQL from 15 to 17 and keeps the old data, as [Move PostgreSQL to a newer major version](/docs/installation/docker-compose#move-postgresql-to-a-newer-major-version) describes. A new install runs 17 from the start: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts.
- On Kubernetes, the chart's own PostgreSQL stays on 15 for an install that has data, as PostgreSQL 17 does not start on it. Moving it to CloudNativePG, which runs 17, with `postgresOperator.cnpg.migrateFrom: standalone` copies it with a dump and a restore, so across major versions too, as [the chart's guide](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) describes. A new install can set `postgresql.image.tag: "17"` before its first start.
- A PostgreSQL of your own moves as its provider describes. Back up first.

To move a ClickHouse of your own from 26.7 to 26.8, back up first, then start 26.8 on the data 26.7 left, with replicas one at a time. It needs no dump and no restore, and 26.7 starts on that data again if you have to go back.

### Release channels

OneUptime releases often, and a minor release can carry breaking changes. Pick the channel your install follows:

| Channel | What it runs | Docker Compose | Kubernetes |
| --- | --- | --- | --- |
| `release` | Every release, as soon as it is out. The default. | `APP_TAG=release`, or `enterprise-release` | The newest chart |
| `stable` | The newest release that has been out for a week with no fix release. Fewer updates, each one proven. | `APP_TAG=stable`, or `enterprise-stable` | The chart of the newest stable release, with `updateCheck.channel: stable` |

Once a day, the stable channel moves to the newest release that has been out for 7 days with no fix release of its major and minor version. It never skips a major version, and it moves to a new major version only once that version's notes on this page say what you need to do for it. That release's notes on [GitHub](https://github.com/OneUptime/oneuptime/releases) then begin with "Stable channel", and the `stable` branch and the images' `stable` and `enterprise-stable` tags point at it. `release` stays the newest release, and a pinned version, such as `APP_TAG=18.3.0`, stays where it is.

- On Docker Compose, set `APP_TAG=stable` in `config.env`, then run `npm run update`. It moves this folder to the `stable` branch and follows it from then on, as it follows `release` with `APP_TAG=release`. When the release that runs is newer than the newest stable release, it stops before it changes anything: set `APP_TAG` to the release that runs until the stable channel passes it.
- On Kubernetes, upgrade to the chart of the newest stable release, whose version is the release's, with `helm upgrade my-oneuptime oneuptime/oneuptime --version <stable release> -f values.yaml`, and set `updateCheck.channel: stable` in your values file.

On the stable channel, the [update check](/docs/self-hosted/update-checks) offers stable releases only, and the edition label and the footer's pill say the installation follows the stable channel.

### Rolling back

Going back to the release you ran before an upgrade takes OneUptime's code back, not its data. No database migration runs backwards: the older release runs on the database as the newer one left it, with the newer schema and everything written since the upgrade. Schema migrations are written so that the releases of the major version before keep working on the schema they make, and `npm run rollback` reads the ones since the release it goes back to before it changes anything. Where the older release cannot run on the newer database, restore the backup you took before the upgrade instead: what was written since that backup is lost. Some major versions' notes say what else going back across them takes, as [Going back across a major version](#going-back-across-a-major-version) lists. Going back also takes PostgreSQL, ClickHouse and Valkey back to the older release's images: [Datastore versions](#datastore-versions) says which of those moves can go back on the same data. A release before 19.0.0 does not go on with everything that was under way: [Going back to a release before 19.0.0](#going-back-to-a-release-before-1900) says what it leaves behind.

| Install | What to run | What stays | When to restore instead |
| --- | --- | --- | --- |
| Docker Compose | `npm run rollback` | The database, with the newer schema and what was written since the upgrade. `config.env` with your values, and the telemetry in ClickHouse. | When `npm run rollback` stops and names a backup the older release made, or a major version's notes say so: `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` |
| Kubernetes with Helm | `helm rollback my-oneuptime` | The database, as the newer release's migration Job left it, and every persistent volume. | When a major version's notes say so: restore the volume snapshot or the PostgreSQL backup you took before the upgrade. |
| Kubernetes with Helm and CloudNativePG | `helm rollback my-oneuptime` | The CloudNativePG cluster and its data: the chart never deletes its `Cluster`. | When a major version's notes say so: CloudNativePG restores a volume snapshot as a new cluster that starts from it (`bootstrap.recovery`). |

A release that does not know these yet handles them differently. See to them before you go back:

- **Overrides on one on-call schedule** count for every policy and schedule in a release before 19.1.0: whoever covers gets all of the away person's pages, and somebody skipped with nobody to cover is not paged at all until the override ends. Delete those that have not ended under each schedule's **Overrides**, and add the ones you still need on a policy instead.
- **SMS messages and calls that wait for a summary**, in a project that limits them under **On-Call → Settings → SMS & Call Limits**, are not sent by a release before 19.1.0, which knows of no summaries. Turn the limit off half an hour before you go back, so that none is waiting.
- **Codes of an authenticator app** are refused by a release before 19.1.0 once 19.1.0 has run for a day: from then on, their secrets are stored encrypted. Go back within a day. Later, whoever signs in with such codes uses a backup code or a security key, or a master admin turns off their two-factor authentication until you upgrade again.

#### Going back on Docker Compose

```bash
npm run rollback
```

`npm run rollback` goes back to the release that ran before this one, which `npm start` and `npm run update` record. After an update whose release did not start, it goes back to the one that ran until then. To go back to another release, name it, as in `ONEUPTIME_ROLLBACK_TO=17.3.0 npm run rollback`. It checks out the release's tag and sets `APP_TAG` in `config.env` to it, with the `enterprise-` prefix on the Enterprise Edition, then pulls the release's images and starts them with the release's own compose files. Before it changes anything, it reads the schema migrations since that release: when one of them drops or changes what the release uses, it changes nothing, and names the newest backup the release made. Like `npm run update`, it checks what the pull needs before it changes anything, and `ONEUPTIME_SKIP_PREFLIGHT=true npm run rollback` skips those checks. When the older release's images cannot be pulled, it says so under Docker's error: the release that ran still runs, and this folder's files and `config.env` are the older release's. Once Docker can pull, run `npm run rollback` again, or `npm start` when the older release has no `npm run rollback`.

To go back on a backup the older release made, name the backup:

```bash
ONEUPTIME_ROLLBACK_RESTORE=db-2026-12-01T0215Z-v17.3.0.backup npm run rollback
```

A backup's name ends with the release that made it, and `npm run restore` shows that release before it restores. `npm run rollback` puts the backup in the database's place with `restore.sh --rollback`, which saves the database it replaces first and keeps the backup's schema as it is, then starts the release that made the backup on it. What was written since the backup is lost. When that release's images cannot be pulled then, OneUptime stays stopped on the backup, as `npm run rollback` says: once Docker can pull, `npm start` starts the release on it.

`npm run rollback` goes back as far as 14.0.94. To go back to an older release, check out its tag, set `APP_TAG` to it, and run `npm run pull` and `npm start`.

`APP_TAG` stays at the release you went back to, so `npm run update` leaves OneUptime there, and `ONEUPTIME_UPDATE_TO=<version> npm run update` moves it to another release. To follow the newest release again, set `APP_TAG` back to `release`, or `enterprise-release` on the Enterprise Edition, and update:

```bash
git checkout release
node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG release
npm run update
```

#### Going back on Kubernetes

```bash
helm rollback my-oneuptime
```

`helm rollback` takes the chart, your values and the images back to the revision before. `helm history my-oneuptime` lists the revisions, and `helm rollback my-oneuptime <revision>` goes back to one of them. The images go back while `image.tag` names a version, as the published chart sets it: `release` follows every release, so the pods would pull the newest one again. The database stays as the newer release's migration Job left it, and the older release's pods run on it.

With CloudNativePG, `helm.sh/resource-policy: keep` leaves the chart's `Cluster`, with its volumes, in place through `helm rollback` and `helm uninstall`. CloudNativePG restores a volume snapshot as a new cluster that starts from it (`bootstrap.recovery`), as the chart's [PostgreSQL notes](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#backups-cloudnativepg-volume-snapshots) describe.

#### Going back to a release before 19.0.0

The releases before 19.0.0 run on Node.js, and do not look where the releases since keep work that is due later. Scheduled workflows, runbook schedules, maintenance windows, announcements and reminders go on. This does not:

- **Workflow runs that wait**, on a **Sleep** block or for an approval, are never woken. Each stays **Waiting**, and ends with **Error** 10 minutes after it was due, without its remaining steps. `npm run rollback` lists them before it goes back, and **Workflows → Runs** shows each project's own. Run those workflows again by hand.
- **An incident of the last minute before the switch** can page its on-call people up to 6 minutes after it was declared.
- **A scheduled workflow can run twice** on Kubernetes, in the minute in which the pods of both releases run.
- **A workflow schedule made or changed since the upgrade** can start up to an hour late where the older release keeps its queues in a Valkey of their own (`VALKEY_QUEUE_HOST`). For it to start on time, delete that Valkey's keys `queue:schedules-reconciled:*` before you go back.
- **Runbook runs that are under way** are taken up by nobody, and each ends as failed once the time of its steps is over. Let them end before you go back, or run those runbooks again by hand. **Runbooks → Executions** lists them.
- **Telemetry that ClickHouse had not taken yet** stays, with Docker Compose, in the `telemetry-wal` volume, which the older release does not read. Go back while ClickHouse answers: the app then writes what it holds within seconds. What is still in the volume is written once you upgrade again.
- **Webhooks that AI agents registered for events**, and what you chose under **Earned Autonomy**, are not known to the older release. Register and choose them again there if you need them. They are back when you update again.
- **Profiles that arrived since the upgrade** show few of their functions in a release before 18.4.0, which does not know that OneUptime stores a call stack once and not with every profile. A Profiles monitor there finds too small a **Function Share (in %)** until its window holds only newer profiles. The others are complete again when you update again.

#### The backup taken before an upgrade

With the Enterprise Edition's [backups](/docs/installation/backups) set up and scheduled backups on, an upgrade that has database migrations to run backs PostgreSQL up first, and runs none of them until that backup has succeeded. The release that runs takes it, so OneUptime keeps serving meanwhile. **Settings → Backups** lists it as **Before an upgrade**. It is the backup to restore when the older release cannot run on the newer database: restore it as any other, and what was written since it is lost. It is kept however old it is, until the next upgrade's backup succeeds.

An upgrade with no migration to run takes none. When the backup fails, is cancelled, or is not done within `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES` (60), no migration runs, and the upgrade stops with the backup's error. To upgrade once without it, with your data backed up some other way, set `SKIP_PRE_UPGRADE_BACKUP=true` for that upgrade.

:::tabs
@tab Docker Compose
`npm run update` has the backup taken before it changes anything, while the app that runs still serves, and says how it goes every 30 seconds. The new release finds that backup as it starts, and migrates at once. With `docker compose pull` and `npm start`, the new release's migrations wait for the backup, which the release that runs takes. Where none runs, they wait three minutes for one, then go on without it, and say so.
@tab Kubernetes
The migration Job waits for the backup, which the pods of the release that runs take. With `migrate.hook: true` the Job is a pre-upgrade hook, so `helm upgrade` waits for the backup as well: give it a `--timeout` that allows for it. The Job's `activeDeadlineSeconds`, when you set one, is lengthened by `migrate.preUpgradeBackup.timeoutMinutes` (60). `migrate.preUpgradeBackup.skip: true` upgrades once without the backup.
:::

#### Going back across a major version

These major versions' notes say what going back across them takes, besides the above:

| Going back | What it takes |
| --- | --- |
| From 16 to 15 | Going back within a day of the upgrade: after that, 15 cannot read the keys and credentials 16 encrypted. See [What you need to do for 16](#what-you-need-to-do-for-16). |
| From 14 to 13 | See [Rolling back to 13](#rolling-back-to-13). The Kubernetes agent chart goes back with `helm rollback`, and within a week of the upgrade its in-cluster Runner comes back with it: see [Kubernetes agent chart: the Kubernetes AI agent](#kubernetes-agent-chart-the-kubernetes-ai-agent). |
| From 13 to 12 | Keeping the old cache Secrets and the `REDIS_*` settings until you know you are staying on 13. See [Rolling back to 12](#rolling-back-to-12). |
| From 12 to 11 | Restoring the backup you took before the upgrade. See [Upgrading from OneUptime 11 → 12](#upgrading-from-oneuptime-11-12). |
| From 11 to 10 | Renaming the old ClickHouse tables back first, if you renamed them. See [Before upgrading, rename the old tables](#before-upgrading-rename-the-old-tables). |

## Community and Enterprise Edition images

OneUptime now ships the app as two images. The **Community Edition** is open
source under the Apache License 2.0 and includes SAML and OIDC single sign-on,
global SSO and "Require SSO to sign in". The **Enterprise Edition** adds the
enterprise modules from the repository's `ee/` directory: SCIM, team
compliance, audit logs and the enterprise Health dashboards in the Admin
Dashboard. Before this change both editions ran the same code, and
`IS_ENTERPRISE_EDITION` decided which features were switched on. Now the image
decides, and the Community image does not contain the `ee/` directory.

The [Enterprise Edition](/docs/self-hosted/enterprise) page has the full
feature comparison, licensing details and what happens when you switch
editions.

### What to do before you upgrade

- **Community Edition without SCIM:** nothing. Upgrade as usual.
- **Community Edition with custom roles, IP allowlists, status page access
  controls, or Powered by OneUptime hidden:** custom roles, IP allowlists and
  status page access controls moved to the Enterprise Edition. The ones you
  set keep applying, and you can remove them, but not create or change them.
  Status pages show Powered by OneUptime again. Switch to the Enterprise image
  to keep managing them.
- **Helm with `image.type: enterprise-edition`:** nothing. The chart already
  pulls the `enterprise-` images, which now contain the enterprise modules.
- **Docker Compose with `IS_ENTERPRISE_EDITION=true`:** switch to the
  Enterprise image when you upgrade by setting `APP_TAG=enterprise-release`
  (or `enterprise-<version>`) in `config.env`. `APP_TAG=release` is the
  Community image, and `IS_ENTERPRISE_EDITION=true` no longer switches anything
  on. `npm run update` makes this change for you while
  `IS_ENTERPRISE_EDITION=true` (`release` becomes `enterprise-release`, a
  pinned `13.0.7` becomes `enterprise-13.0.7`) and prints what it changed.
  The App now **refuses to start** when `IS_ENTERPRISE_EDITION=true` is set on
  the Community image, instead of silently stopping SCIM provisioning and
  audit logging. The error says what to set:
  `APP_TAG=enterprise-<version>` to keep the Enterprise Edition, or
  `IS_ENTERPRISE_EDITION=false` to run the Community Edition.
- **Community image with SCIM already configured:** SCIM provisioning stops
  with this upgrade, including deprovisioning. Switch to the Enterprise image
  to keep it. Otherwise, read [Switching from Enterprise to Community](/docs/self-hosted/enterprise#switching-from-enterprise-to-community)
  before you upgrade. It explains what stops and who to remove first. To run
  the Community Edition, also set `IS_ENTERPRISE_EDITION=false`. Single
  sign-on is not affected: the Community image serves it too.

Your configuration is never deleted, and no migration is needed to switch
editions in either direction.

### Licensing after the upgrade

The Enterprise Edition now checks its license:

- **An install with a license key** keeps working. It checks the license with
  OneUptime when it starts and once a day. If the license expires, everything
  keeps working for a 30-day grace period, and after that the same happens as
  for an install with no license.
- **An install with no license**, for example one that ran the Enterprise
  Edition on `IS_ENTERPRISE_EDITION=true` alone, gets a 14-day trial from the
  first start of this release. **If you use SCIM or audit logging, activate a
  license before the trial ends.** After the trial, SCIM provisioning stops and
  audit logging stops recording. Enterprise configuration also becomes
  read-only and the enterprise Health dashboards are locked. Single sign-on is
  not affected. Everything resumes, without a restart, as soon as you activate
  a license. The trial is for evaluation: production use of the Enterprise
  Edition requires a OneUptime Enterprise subscription. See
  [When a license expires or is missing](/docs/self-hosted/enterprise#when-a-license-expires-or-is-missing).
- **Air-gapped installs** can activate with a signed license token instead of
  a key. See [Offline activation](/docs/self-hosted/enterprise#offline-activation-air-gapped-installs).

### OneUptime Cloud customers

Nothing changes for you. OneUptime Cloud runs the Enterprise Edition, and your
plan still decides which features you get: SSO, OIDC, SCIM and team
compliance on the Scale plan and above, and audit logs on the Enterprise plan.
Projects on the Scale plan now see the SSO, OIDC, SCIM and team compliance
settings that used to show an upgrade prompt.

### API and endpoint changes

- `GET /api/global-config/license` returns the license key, the license token,
  the instance list, the instance ID and version details only to master
  admins. Other callers get the edition and the license status.
- Self-hosted installs no longer serve the license-server endpoints under
  `/api/enterprise-license/`. Only oneuptime.com uses them.
- The SCIM endpoints keep their exact paths on the Enterprise Edition, so
  identity provider configuration does not change. On the Community Edition
  they return `404`. On the Enterprise Edition they refuse requests while the
  license is lapsed (after the trial or grace period), and answer again as
  soon as a license is activated.
- The SSO and OIDC endpoints (SAML sign-in and ACS URLs, OIDC redirect URIs,
  and the global SSO endpoints) keep their exact paths and are served by both
  editions in every license state.

## Upgrading from OneUptime 18 → 19

OneUptime 19 runs the server, probe, Runner, CLI and agents on Rust instead of
Node.js, keeps background jobs in PostgreSQL, and runs synthetic monitor
browsers in their own `browser-runner` container. Upgrade from 18 — if you are
still on 17, do 17 → 18 first.

### What you need to do for 19

1. **If a probe you run yourself checks synthetic monitors, start a browser
   runner beside it.** From 19.0.0, the probe's image has no browsers: they
   run in a second container, `oneuptime/browser-runner`. Docker Compose
   starts one beside `probe-1`, and the Helm chart one in each probe's pod,
   so those need nothing. For a probe you started with `docker run`, the
   install script, or a Compose file or Deployment of your own, follow
   [Run synthetic monitors](/docs/probe/custom-probe#run-synthetic-monitors).
   For the standalone quickstart, download `compose.quickstart.yml` and
   `compose.quickstart.seccomp.json` again, as
   [Docker Compose](/docs/installation/docker-compose) says. A synthetic
   monitor that none of its probes can check says so on its page, and its
   owners are told once.
2. **If a connection pooler of yours stands in front of PostgreSQL, check
   that it keeps prepared statements.** From 19.0.0, OneUptime does not
   start behind a pooler in transaction mode that keeps none. PgBouncer
   keeps them from 1.21 on, with `max_prepared_statements` above 0: its
   default is 200 from 1.24 on, and 0 before. Ask your provider the same
   of a pooled endpoint, or point `DATABASE_HOST`, `externalPostgres.host`
   on Helm, at PostgreSQL itself. `npm start` asks the pooler before it
   replaces the release that runs, and on Kubernetes the old pods serve
   until a new one has connected. The PgBouncer that OneUptime brings
   keeps them. Behind a pooler of yours in transaction mode, set
   `DATABASE_DIRECT_HOST` and `DATABASE_DIRECT_PORT`,
   `externalPostgres.direct` on Helm, to PostgreSQL's own address too:
   OneUptime hears there of new background jobs, and without it each
   starts up to 10 seconds late.
3. **If the certificate of PostgreSQL, Valkey or ClickHouse stops the
   upgrade, change what the message names.** OneUptime checks the
   certificate of a datastore it reaches over TLS, as before. It does not
   start while it refuses PostgreSQL's, and goes on without a Valkey or a
   ClickHouse whose certificate it refuses. So `npm start` and
   `npm run update` ask each datastore before they replace the release that
   runs, and on Kubernetes the migrate Job stops and the old pods serve. The
   message says what is wrong and which setting to change. A certificate passes when it is for a
   server and names the host OneUptime connects to, when neither it nor the
   CA that signed it has expired, and when the setting for the CA holds
   that CA, marked as one (`CA:TRUE`), or the certificate itself. Leave the
   setting empty for a public CA. For the standalone quickstart, ask before
   you start the new release:

   ```bash
   docker compose -f compose.quickstart.yml pull app
   docker compose -f compose.quickstart.yml run --rm --no-deps -T app migrate --check-connection
   ```

   This makes a certificate that passes, for `db.example.com`. Give the
   datastore `server.crt` and `server.key`, and put `server.crt` in
   `DATABASE_SSL_CA`, `VALKEY_TLS_CA` or `CLICKHOUSE_TLS_CA` (on Helm, in the
   `ca` value of the datastore):

   ```bash
   openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj "/CN=db.example.com" -addext "subjectAltName=DNS:db.example.com" -keyout server.key -out server.crt
   ```

   Three things no longer pass. A CA in a `BEGIN TRUSTED CERTIFICATE` block
   is not read in these settings: write it anew, with
   `openssl x509 -in old.pem -out new.pem`. A certificate for `localhost` is
   not taken for a PostgreSQL that `DATABASE_HOST` names by its IP address:
   make one that names the address, with `IP:10.0.0.5` in place of
   `DNS:db.example.com` above. And a CA that may sign only for certain names
   (`nameConstraints`) is held to them whatever way the certificate names the
   datastore: make one that may sign for it.
4. **If your Kubernetes backups tell OneUptime how they went, change the
   command they do it with right after the upgrade.** From 19.0.0, the image
   has no Node.js. In your backup jobs, change
   `node scripts/backup-check-in.js` to `oneuptime backup-check-in`, and leave
   what follows it as it is. In Velero's hook, change `node` and
   `/usr/src/app/scripts/backup-check-in.js` to `/usr/local/bin/oneuptime` and
   `backup-check-in`. Until you do, a backup job fails though its backup was
   made, with `exec: "node": executable file not found in $PATH` in its log.
   Velero says nothing, and after 7 days **Server Setup** calls your backups
   out of date. What the chart reports of CloudNativePG's backups needs no
   change. See
   [Tell OneUptime about your backups](/docs/installation/kubernetes#tell-oneuptime-about-your-backups).
5. **If a firewall or a bot filter lets your probes in by their name, let the
   new name in before you upgrade.** From 19.0.0, the checks of Website and
   API monitors carry the `User-Agent` `OneUptime-Probe/<version>`, such as
   `OneUptime-Probe/19.0.0`. Up to 18.7 it was `axios/<version>`. A rule that
   knows only the old name turns the checks away as soon as the probe is
   updated, and the monitors go offline though the website is up. An API
   monitor that sets a `User-Agent` header of its own goes on sending that.
6. **If you run OneUptime from manifests or `docker run` commands of your own,
   with a cache named `redis`, set `VALKEY_HOST=redis` before you upgrade.**
   Up to 18.7, OneUptime looked for its cache at `redis` when neither
   `VALKEY_HOST` nor `REDIS_HOST` was set. From 19.0.0 it then runs without a
   cache of that kind, and each replica keeps its counts, locks and live
   updates to itself. With Docker Compose and the Helm chart, there is nothing
   to do.
7. **If you give a probe files of your own, such as a Kerberos ticket or a
   certificate, make them readable by user `65532`.** From 19.0.0, a probe
   runs as that user. Up to 18.7 it ran as root, so a file that only root
   may read is closed to it now. Change that before you upgrade the probe:
   on the host, `sudo chown 65532 <file>` does it. In Kubernetes,
   `fsGroup: 65532` in the pod's `securityContext` does it for the files of
   a Secret or a ConfigMap, and the Helm chart sets it.

   If a monitor signs in to SQL Server with Windows Integrated
   Authentication, its checks fail until the probe has a keytab or a ticket
   that it may read, and the monitor goes offline. Give the probe a keytab
   and name it in `KRB5_CLIENT_KTNAME`, as
   [SQL Monitor](/docs/monitor/sql-monitor) says under **Windows Integrated
   Authentication**: the probe then gets its tickets itself, and renews
   them. If you renew a ticket yourself, do it as that user, and name the
   ticket in `KRB5CCNAME`: the probe no longer looks at `/tmp/krb5cc_0`,
   where root's is. Only the probe's own image, `oneuptime/probe`, can sign
   in this way now. A probe on Windows, or one that runs outside that
   image, no longer can. It needs no ODBC driver, so take
   `SQL_SERVER_ODBC_DRIVER` out of its settings.

   If you start a probe with `no-new-privileges`, as the Compose files up
   to 18.7 did, leave it out, or update Docker to 26 or later: before 26,
   Docker gives a user other than root no right to ping with it. Ping and
   IP monitors then try a connection to port 80 instead, which many hosts
   do not answer, and discovery scans find nothing.
   [Custom Probes](/docs/probe/custom-probe) says under **What a probe
   needs to ping** what else gives a probe that right.
8. **If you set daily ingestion budgets, compare them with Telemetry Usage
   before you upgrade.** From 19.0.0, a budget counts the rows that
   telemetry is stored in, as **Telemetry Usage** and billing do. Up to
   18.7 it counted what arrived. In a request, the attributes of a service
   or a host stand once for all its records; once stored, every row repeats
   them. So the same telemetry can count many times what it did, and a
   budget that was enough for a day can be used up by noon. That signal is
   then refused until the budget resets, and what is refused is lost.
   [Telemetry Usage](/docs/telemetry/usage) in the Admin Dashboard has
   counted what is stored all along: take each signal's heaviest day from
   it, and raise a budget that is smaller, under **Settings → Server →
   Ingestion Budgets** or on the project's own **Ingestion Budgets** page.
   The budgets of ingestion keys, teams and labels count the same way. Rate
   limits go on counting what arrives.
9. **If a dashboard or an alert of your own reads a metric that only
   Node.js has, change it.** OneUptime no longer runs on Node.js, so from
   19.0.0 on it no longer records
   `process.runtime.nodejs.memory.heap.used`,
   `process.runtime.nodejs.memory.heap.total`,
   `process.runtime.nodejs.memory.heap.limit`,
   `process.runtime.nodejs.memory.heap.utilization`,
   `process.runtime.nodejs.memory.external`,
   `process.runtime.nodejs.memory.array_buffers`,
   `process.runtime.nodejs.gc.duration`,
   `process.runtime.nodejs.active_resources`,
   `oneuptime.process.uncaught_exception.count` and
   `oneuptime.process.unhandled_rejection.count`. An alert on one of them
   never fires again. Watch `process.runtime.nodejs.memory.rss` against the
   container's memory limit instead. The other metrics keep their names:
   see [Monitor OneUptime](/docs/self-hosted/monitor-oneuptime).
10. **If people call a Twilio number to reach whoever is on call, change
    that number after you upgrade.** From 19.0.0, Twilio tells OneUptime
    when a call is over, so a caller who hangs up while a message is read to
    them is a missed call at once. A number you add to an incoming call
    policy from then on is set up for it. Each number you added before needs
    it by hand: open it in the Twilio Console and set **Call status
    changes** to `https://<your host>/notification/incoming-call/ended`,
    with HTTP POST. Until then, the policy's owners hear of such a call only
    after 26 hours. See
    [Incoming Call Policy](/docs/on-call/incoming-call-policy).
11. **If you run the SIP Voice Gateway, check two of its settings before you
    upgrade to 19.1.0.** Without `SIP_VOICE_GATEWAY_SECRET` it places no calls
    any more, and without `SIP_INBOUND_ALLOWED_IPS` it takes none: anyone who
    reached it could have it call, or call in. Set the first to the secret that
    OneUptime signs its requests with, and the second to the addresses of your
    telephone system, with commas between them. In the Helm chart they are
    `sipVoiceGateway.gatewaySecret` and `sipVoiceGateway.inbound.allowedIps`.
    The gateway's log says at its start which of the two is missing.
12. **If a probe on GKE runs synthetic monitors of services in its own cluster,
    allow it private networks before you upgrade to 19.2.0.** GKE gives these
    services addresses that look public. From 19.2.0, a probe that may not check
    private networks refuses these addresses for synthetic monitors too, as it
    does for website and API monitors, and the monitors go offline. Set
    `probes.<key>.allowPrivateNetworkMonitors: true` in the Helm chart, or
    `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` elsewhere.
13. **If your server cannot send email, tell people that the server's SSO,
    Google and Microsoft remove the password they have, once.** Such a server
    has never confirmed anybody's email address, so somebody could have made an
    account with another person's address. The first time a person signs in
    with one of these after the upgrade to 19.2.0, OneUptime removes the
    password, passkeys, two-factor authentication and connected MCP clients
    their account had, signs it out everywhere else, and shows a page that says
    so. A project's own provider removes nothing. People go on signing in the
    way they just did, and can set a new password under **User Profile →
    Security → Password Management**. Somebody whose projects all have **Manage
    Sign-In with SSO** on cannot, and has no use for one. Whoever is a master
    admin at the upgrade keeps everything. Somebody you make a master admin
    later does not, and should set a new password at once: it lets them in when
    the provider fails. While the whole server requires SSO, what other people
    have saved stays, and only their sessions and MCP clients without SSO end.
14. **If people from outside could sign up on your server, look through its
    accounts.** Up to 17.0.0, a self-hosted server took the address of
    everybody who signed up as proved, so somebody could have made an account
    with another person's address. In the Admin Dashboard, open **Users** and
    look for accounts you do not know. Delete one that nobody should have. If
    you know the owner but not who chose the password, open the account's
    **Authentication** page and click **Clear Sign-In Settings**: that removes
    its password, passkeys and two-factor authentication. Its owner gets in
    again with **Forgot password?**, SSO, Google or Microsoft. MCP clients stay
    connected: look through them in the Dashboard, in each project under
    **Project Settings → AI → MCP Server**.
15. **If the mobile app reaches your server under another address than `HOST`,
    change the address in the app.** From 19.2.0, after SSO, Google or
    Microsoft the app checks that the server that signed the person in is the
    one it is connected to. An app that was given another address of the same
    server, such as an internal name, says which address the server has: enter
    that one in the app.
16. **If an AI client is or was connected to OneUptime as Read only, replace the
    keys that it could read.** Before 19.2.0, such a client got a secret key
    when it asked for it by name and the person who connected it may change the
    record: the key in the webhook URL or the email address of a workflow, and
    the keys that data is sent to a monitor with. It gets none of them any more,
    but a key that it has read goes on working until you replace it. **Project
    Settings → AI → MCP Server** lists the clients that are connected now, with
    what each may do under **Access**. One that you disconnected is not there
    any more, but the keys it has read go on working too. For a workflow, click
    **Reset URL** in its webhook trigger, or **Reset address** in its email
    trigger. For a monitor, click **Reset Incoming Request Secret Key**, **Reset
    Server Monitor Secret Key** or **Reset Address** on its **Settings** page.
    Then give the new URL, address or key to whatever used the old one. A client
    that needs such a key has to be connected again with **Read and write**.
17. **If a role, a team or an API key is limited to labels or to owned
    resources, check that it still reaches what it needs.** From 19.2.0, these
    limits hold in more places:
    - What belongs to a record and has no labels of its own goes by the labels
      of that record: the notes, tasks and evidence of a security case by those
      of its incident, the owners, reported problems and lineage of a table by
      those of its data store, the links and history of a network site by those
      of its probe, and the jobs of a Runner by those of the runbook.
    - A field with a permission of its own is shown, and can be changed, only on
      the records that this permission reaches. Among them are what a Runner's
      job printed, the SNMP credentials of a discovery scan, the webhook address
      of a status page's subscriber and the key of a Runner. A change that
      touches one of them on another record is refused as a whole, and the
      message names the field.
    - What the whole project uses takes a role for the whole project: changing a
      holiday calendar, and connecting Code to GitHub or another code host. A
      Slack user group or a Microsoft Teams tag that follows on-call schedules
      is changed by roles that reach one of these schedules.
    - A permission or a block that is limited to labels goes with the last of
      them. Before 14.0.95 it stayed, and reached the whole project: the upgrade
      removes what is left of that, where it can tell. It cannot tell for a
      permission of a team or an API key that has no label left at all. So look
      through those that reach the whole project: if you meant one for some
      labels only, pick its labels again or delete it. A team's opens with
      **Only resources with certain labels** picked, and no label.

    If somebody misses something after the upgrade, or a script of yours is
    refused, put one of the role's labels on the record that the missing or
    refused part belongs to, such as the incident, data store, probe, runbook,
    Runner or status page, or give the role for the whole project.
18. **If a script or Terraform chooses the secret keys of your monitors,
    workflows, forms or telemetry, give each record a key of its own.** From
    19.2.0, a key that another record has, or that another project had before,
    is refused, and so is Terraform's `create_before_destroy` with a fixed
    key. Where records share a key already, only one of them gets what is sent
    with it. After the upgrade, the owners of each project concerned get an
    email that names their records and says which of them gets it: reset the key
    of the others, and give the new keys to what sends to them. If your server
    sends no email, search its log for `These records have the same key`.
19. **If a project has the same service, cluster or application twice, in two
    spellings, keep the one that gets the telemetry.** From 19.2.0, telemetry
    goes to the one whose name is spelled exactly as it is sent, and no longer
    to the one that was there first. Look for such pairs, such as `Prod` and
    `prod`: move the monitors, owners and labels you need to the one that
    receives the telemetry, and delete the other.

### Other changes in 19

These change how OneUptime behaves after the upgrade. Read them if you update
from a Node.js release with queued jobs, install with the Helm chart, build on
the probe's image, send RFC 3164 syslog, use MySQL or SQL Server connections,
script the API, the CLI or the MCP server, sign people in with single sign-on,
give people custom roles or blocks, or run the Kubernetes or infrastructure
agent.

:::details Read the other changes in 19
- **When you update from a release that ran on Node.js (up to 18.7), let it
  finish its queued jobs first.** Those releases kept their background jobs in
  Valkey (BullMQ); OneUptime now keeps them in PostgreSQL. On Docker Compose,
  `npm run update` and `npm run upgrade` wait up to two minutes for the old
  release to empty its queues, say what is left, and at a terminal ask before
  they go on. The new release finishes by itself what was still to be done for
  the incidents, alerts, episodes and maintenance events of the day before, such
  as paging. It also goes on with the telemetry and workflow runs still queued
  in the old Valkey: the one that `VALKEY_HOST` names, or with Docker Compose
  the one that the old release left running. Jobs left in any other queue are
  not run. Once nothing is left in that Valkey, `npm start` removes its
  container. On the standalone quickstart, you remove it yourself: see [Update
  the quickstart](/docs/installation/docker-compose#update-the-quickstart). On
  Kubernetes, [the chart's upgrade
  notes](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/upgrade-notes.md#upgrade-notes)
  have the command that shows whether the queues are empty. Once they are, run
  `helm upgrade`. While it replaces the pods one by one, the new servers leave
  the scheduled jobs to the old ones until those have stopped, so none runs
  twice. Only where the queues have a Valkey of their own outside the chart
  (`externalValkey.queue.host`), add `deployment.updateStrategy.type: Recreate`
  for that upgrade: there the new servers do not see the old ones.
- **From 19.0.0, the app keeps the telemetry it accepts on disk until
  ClickHouse has stored it.** Docker Compose gives it a volume for that, and
  on Helm `telemetryWal.volume` decides where each pod keeps it: `disk` by
  default (an `emptyDir` on the node's disk that survives a container
  restart), `memory`, `claim`, or `""` (the pod's `/tmp`). If you run the
  app's container yourself on a read-only root file system, mount a volume at
  the directory that `TELEMETRY_WAL_DIR` names. Without one, the app keeps up
  to 24 MiB of it in memory, says so in its log, and loses what ClickHouse has
  not stored when the container stops.
- **From 19.1.0, the Helm chart takes away what its containers do not need.**
  They run as a user of their own and not as root, gain no rights, keep only
  the capabilities they use, run under the `RuntimeDefault` seccomp profile on
  a read-only root file system, and hold no token for the Kubernetes API.
  PostgreSQL and ClickHouse still start as root, to give their user the data
  you have: the upgrade restarts the databases once and moves no data. What
  you set yourself stays as it is. There is something to do only if you added
  something to these pods: set `automountServiceAccountToken: true` for a
  container that uses the Kubernetes API, and
  `<service>.containerSecurityContext.readOnlyRootFilesystem: false` for
  something that writes into OneUptime's image. `platform.preset: none` brings
  back the pods of earlier releases. [What each container may do](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do)
  lists every container.
- **From 19.1.0, the probe's image has only the programs that the probe
  starts.** It no longer has a shell, a package manager, `dig`, `nslookup`,
  `kinit` or `klist`, so your vulnerability scanner stops listing what these
  bring. Every check works as before, also of a SQL Server with Windows
  Integrated Authentication. There is something to do only if you run commands
  in the probe's container, or build an image of your own on it. [Test from
  inside the probe](/docs/probe/custom-probe#test-from-inside-the-probe) lists
  the commands that work there: `oneuptime lookup` takes the place of
  `nslookup`. The Dockerfile of an image of your own can still copy files, but
  no longer run commands: copy your certificate authority's certificate to
  `/etc/ssl/certs/`.
- **From 19.1.0, the ingress keeps the keys that stand in an address out of its
  logs.** The address of a heartbeat, of a workflow's webhook or of a password
  reset link is all it takes to use it, and the ingress wrote it whole to its
  access log, and to its error log when the app did not answer. The access log
  now says `[REDACTED]` in place of the key, and the error log leaves these
  addresses out. Logs from before the upgrade still hold the keys: if anyone who
  should not have them could read those logs, replace the keys. From 19.2.0, the
  ingress also keeps out the private links to a request that a form emails, and
  the sign-up link of a new server's first account. Logs of 19.1.0 and earlier
  can still hold them. The sign-up link is of no use once the account exists,
  but a link to a request keeps working: if anyone who should not have it could
  read those logs, turn **Follow-Ups** off for the form. The links it has
  emailed are then closed until you turn follow-ups on again. A proxy, WAF or
  CDN of yours in front of OneUptime still logs whole addresses, unless you
  configure it not to.
- **From 19.1.0, OneUptime's own ClickHouse runs 26.8, a version with
  long-term support.** ClickHouse fixes 26.8 for a year; it stopped fixing
  26.7 in October. There is nothing to do: the upgrade restarts ClickHouse
  once on the data it has, and going back to an earlier release works.
  ClickHouse now also lets the queries that run end before it stops, for up to
  45 seconds on Docker Compose and 90 on Kubernetes, so a restart does not cut
  off what is being stored. If you read ClickHouse's own metrics, in
  `system.asynchronous_metrics` or from its Prometheus endpoint, those of each
  CPU core, disk and network interface have new names:
  `asynchronous_metrics_key_values_mode` set to `legacy_names` in its
  configuration keeps the old ones. A ClickHouse of your own stays as it is
  until you move it: see [Your own datastores](#your-own-datastores).
- **From 19.0.0, a syslog message whose time names no zone is stored at the
  time it arrives, when the two are more than 5 minutes apart.** That is an
  RFC 3164 message (`Feb  5 17:32:18`) posted to `/syslog/v1/logs`. Up to 18.7
  its time was read as UTC, and the log of a device set to its local time was
  stored hours off. The device's time is kept in `syslog.deviceTime`. If a
  relay of yours sends messages later than 5 minutes after they were written,
  let it send RFC 5424, whose times name their zone and are kept.
- **If you ran an `enterprise-test` image of December 2026 with an audit log
  export on, change the keys and tokens in your workflows.** From 14 December
  2026 on, that image wrote the steps of a workflow into the audit log as they
  were typed, with their headers, bodies, addresses and scripts, and what the
  steps of a runbook printed. The export sent all of it on. No release did so.
  The audit log now says which steps changed and never what was typed into
  one, and the entries that image wrote are sent without it too. Replace every
  key, token and password that was typed into a step, keep the new ones in
  secret [workflow variables](/docs/workflows/variables), and delete what your
  destination holds from that time.
- **Files that an `enterprise-test` image of December 2026 wrote for an
  audit log export have other names.** That image called them
  `audit-<first entry id>-<16 characters>.ndjson`, did not compress them, and
  filed them by day, with no folder for the hour. No release did so. Files
  are named and compressed as
  [Audit Log Export](/docs/configuration/audit-log-export) describes, and the
  export goes on after the last entry it sent. If a job loads the files by
  their names, let it load the files from that time once more by theirs.
- **OneUptime now does what `ssl-mode` in a MySQL connection string says.**
  For Data Observability and Data Security, releases up to 18.7 passed over
  that setting and connected without TLS. Where it asks for TLS, a database
  that offers none, or whose certificate is not trusted, is refused now, and
  the error names the setting to change.
  [TLS to PostgreSQL, Redshift and MySQL](/docs/data-observability/connect#tls-to-postgresql-redshift-and-mysql)
  lists what each value does.
- **From 19.0.0, Data Observability and Data Security do not sign in to SQL
  Server with a Windows account.** A database whose connection string names one
  (`User Id=DOMAIN\user` or `Authentication=NTLM`) is no longer read, and its
  page says so. Give it a
  [read-only SQL Server login](/docs/data-observability/connect#a-read-only-login-per-engine).
- **From 19.0.0, the `oneuptime` CLI prints a date in JSON and YAML as an
  object, as the API sends it.** Up to 18.7 it was text. A record's
  `"createdAt": "2026-10-14T09:12:44.000Z"` is now
  `"createdAt": {"_type": "DateTime", "value": "2026-10-14T09:12:44.000Z"}`, so
  let your scripts read `.createdAt.value`:
  `oneuptime incident list -o json | jq -r '.[].createdAt.value'`. With
  `jq -r '.[] | .createdAt.value? // .createdAt'`, a script reads the dates of
  either CLI.
- **From 19.0.0, `list` and `get` of the `oneuptime` CLI leave secret fields
  out.** Up to 18.7 they printed them: an ingestion key's `secretKey`, an LLM
  provider's `apiKey`, the `clientSecret` of a single sign-on. A script that
  reads such a field names it:
  `oneuptime llm-provider list --fields name,apiKey -o json`.
- **Agents and the `oneuptime` command say what is wrong with a certificate
  they refuse.** They take one that is valid today and names the address they
  connect to, when they trust the authority that signed it, or the certificate
  itself. They trust what their machine or container trusts, and what the PEM
  file that `NODE_EXTRA_CA_CERTS` names holds. Where you set
  `ONEUPTIME_AI_DATABASE_CA_FILE`, the AI agent of a database trusts that file
  alone. A name in the Common Name alone counts too, and so does a certificate
  of X.509 version 1. Only XCP-ng's has to list its address in its
  subjectAltName. The agent writes in its log, and tells OneUptime AI, what to
  change. The `openssl` command in the steps above makes a certificate that
  passes.
- **From 19.0.0, the Kubernetes agent runs its log tailer,
  cost agent and AI agent from the `oneuptime/agent` image.** The
  `kubernetes-log-tailer`, `kubernetes-cost-agent` and `kubernetes-ai-agent`
  images are no longer built: 18.7.0 is their last version. If your nodes pull
  through a mirror or an image allowlist, add `oneuptime/agent` to it before
  you upgrade the chart. An upgrade that would still run one of the old
  images, as `helm upgrade --reuse-values` does with the values of the chart
  you installed, stops before it changes anything, with a message that names
  its setting: `logs.api.image.repository`, `cost.agent.image.repository` or
  `aiAgent.image.repository`. Upgrade with `--reset-then-reuse-values`
  instead, and where you set one of those to a mirror of an old image, set it
  to your mirror of `oneuptime/agent`.
- **From 19.0.0, the infrastructure agent is no longer
  published for Arch Linux, Termux, or prebuilt OpenBSD packages.** It is
  published for Linux (`.tar.gz`, `.deb`, `.rpm`, and Alpine `.apk`), FreeBSD
  (x86-64 `.tar.gz`), macOS, and Windows, in the ways the
  [Server / VM Monitor](/docs/monitor/server-monitor) page installs it, and
  auto-selects systemd, OpenRC (Alpine/Gentoo/Artix), SysV init, FreeBSD
  `rc.d`, or OpenBSD `rc.d`/`rcctl` (when built from source). On Arch Linux,
  run the agent's `stop` and `uninstall`, remove its package with
  `sudo pacman -R oneuptime-infrastructure-agent`, then install it with the
  install script and run `configure` and `start` again. On Termux, keep the
  agent of 18.7.0, which goes on reporting but gets no further fixes.
- **From 19.0.0, an account's email address can't be saved
  empty or wrong. Give accounts that lost theirs before an address again.** On
  18.7.1 to 18.7.6, saving an empty email address through the API left the
  account without one, and nobody could sign in to it again. To find such
  accounts, sort the list under **Admin Dashboard → Users** by **Email**: they
  come first, with no address. Open each one, choose **Edit User** and enter
  its address again.
- **From 19.0.0, the `get_` and `list_` tools of the MCP server leave secret
  fields out.** Up to 18.7 they answered with them: a workflow's
  `webhookSecretKey`, a monitor's `incomingRequestSecretKey`, a status page's
  `embeddedOverallStatusToken`. An agent that needs such a field names it in
  `select`.
- **From 19.1.0, each monitor is checked at its own minute of its interval.**
  All monitors checked every 15 minutes used to be due at :00, :15, :30 and
  :45, so a probe had them all to check at once, four times an hour. Checks are
  now spread over the interval: they stay exactly as far apart, and run less
  than an hour later than they did. A monitor that has to be checked at exact
  times keeps them with a cron expression that names them: see [When probes
  check](/docs/monitor/criteria-and-statuses#when-probes-check).
- **From 19.1.0, PromQL on a dashboard finds your project's metrics by the names
  the Metrics page gives them.** A widget did not know a metric's unit: it found
  the metric under a name with any unit, and a pattern of names, such as
  `{__name__=~"system_memory_.+"}`, matched the names without one. Both go by
  the metric's own unit now, as in `system_memory_usage_bytes`, and the name
  without its unit still finds it. A widget whose query names another unit has
  no data after the upgrade, and says so: see [When a query finds
  nothing](/docs/telemetry/promql#when-a-query-finds-nothing).
- **From 19.1.0, people sign in again in a few places.** Visitors of a status
  page or a dashboard with a password enter it once more after the upgrade.
  Whoever changes their email address is signed out everywhere. A reseller's
  token works for an hour, not a year, and those from before no longer work.
- **From 19.1.0, single sign-on in the mobile app needs a recent version of the
  app.** An older one is told to update.
- **From 19.1.0, a new address needs its credential again.** When you change
  where a saved credential is sent, such as the hostname of a network device, the
  issuer of an OpenID Connect provider or the base URL of an LLM provider, enter
  the credential too, or the change is refused.
- **From 19.1.0, only Project Owners and Project Admins get the key of a probe or
  an AI agent through the API**, or may choose it. Anyone else who may create one
  asks them for the key. The answer to a create leaves out what its caller may
  not read.
- **From 19.1.0, some actions of a master admin ask who you are again**: retrying
  or discarding queued jobs, the query console, and restoring or deleting a
  backup. A script with an API key can no longer do them.
- **From 19.1.0, SQL that reaches past the database is refused** in SQL monitors,
  data checks and saved queries: functions that read the server's files or ask
  another server, and ClickHouse settings that lift a limit. A SQL monitor with
  such a query goes offline, and says why.
- **From 19.1.0, AI on an incident or an alert asks before it acts.** Its thread
  starts in **Ask to act**, not **Auto-run**. Whoever chose a mode keeps it.
- **From 19.1.0, the Kubernetes agent checks etcd's certificate.** If you set
  `controlPlane.etcd` with `https://` addresses, give it the CA that signed the
  certificate.
- **From 19.1.0, the TypeScript SDK refuses an empty or relative address of
  OneUptime**, and a path that does not start with `/`.
- **From 19.1.0, `$__rate_interval` on a dashboard goes by how often a metric is
  sent.** On a short time range it was one minute for every metric, so `rate()`
  found a single point, or none, of a metric sent once a minute. It is four times
  as long as the metric's points are apart now, and at least one minute. A chart
  that had gaps or no data has a line after the upgrade. For a metric sent every
  30 seconds the window is two minutes: the line of `rate()` is smoother, and
  `increase()` counts twice as long, so its numbers are about twice as high.
  Nothing changes for a metric sent every 15 seconds or more often. To keep the
  window, write it into the query: `rate(http_requests_total[1m])`.
- **From 19.2.0, OneUptime no longer keeps the cookies of a request to a
  heartbeat or webhook address.** Somebody who opened such an address in the
  browser they use OneUptime in sent their session along, and whoever may read
  the monitor or the workflow's run could read it there. The upgrade takes the
  cookies out of the requests that monitors keep. What was written elsewhere
  stays: incidents, alerts and notes whose text quotes a request's headers, and
  the logs of monitors and workflows. If somebody may have opened such an
  address in their browser, let them sign out once, which ends that session at
  once. Otherwise it ends by itself, after 30 days at the latest.
- **From 19.2.0, the link that verifies an email address may ask for the
  password.** In the browser somebody signed up in, the emailed link works with
  one click, as before. In another browser, or on another device, the page asks
  for the password they chose, or lets them go on without it: then the password
  is removed, and they set a new one or sign in with an emailed link. Whoever
  changes their email address opens the link in a browser that is signed in to
  their account.
- **From 19.2.0, whoever becomes a master admin signs in again.** Their
  sessions end with the promotion. A master admin who is signed in through a
  project's own SSO provider is signed out within 15 minutes of the upgrade,
  and signs in again another way, such as with their password or the server's
  own provider.
- **From 19.2.0, what was added to an account goes when its owner confirms the
  address, if a project's own provider made that account or was first to open
  it.** This concerns self-hosted servers. The first sign-in with the server's
  SSO, Google, Microsoft or a link from an email removes the password, passkeys,
  two-factor authentication and MCP clients that such an account has, and signs
  it out everywhere else. A page or an email says so.
- **From 19.2.0, a SAML response that is larger than any real one is refused.**
  That is one with more than 50,000 elements and attributes, or more than 8 MB
  of signed text. 10,000 groups stay within both. Whoever is refused reads what
  to change at the identity provider: let it send only the groups that OneUptime
  needs.
- **From 19.2.0, the providers of a blocked project sign nobody in**, and a
  domain whose name you change has to be verified again.
- **From 19.2.0, OneUptime Cloud asks people to confirm each sign-in provider of
  a project.** Whoever confirmed a project's single sign-on before the upgrade
  goes on signing in through the providers that the project had then. A provider
  that was added later asks once more by email, and so does one whose
  certificate, issuer, addresses, client ID or email claim changes: tell your
  people before you renew a certificate. Whoever has two-factor authentication
  is asked for a code once for each provider. Self-hosted servers ask for none
  of this.
- **From 19.2.0, people with a block cannot give away what it takes from
  them.** If one of somebody's teams blocks a permission, they can no longer
  give a team, a custom role or an API key a permission that holds a part of it,
  invite somebody into a team that has one, or set a workflow to run with one.
  The refusal names the block. A Project Owner with a block still gives teams
  everything. An API key with a block is held to it too: take the block off a
  key with which a script adds people, teams or permissions.
- **From 19.2.0, nobody gets rid of a team's block by leaving.** Where single
  sign-on or SCIM puts people on a project's teams, somebody whose last team
  blocks a permission can no longer leave the project by themselves: a Project
  Owner takes them off the team. Whoever turns down one invitation to a project
  turns down all of that project's, as accepting one accepts them all.
- **From 19.2.0, changing many records at once takes the permission to read them
  too.** That is running label, owner and naming rules on records that exist,
  reconnecting a video call connection, and applying the changes of a monitor
  template. The built-in roles have both permissions. Give a custom role or an
  API key that is refused the one that the message names. A block on editing
  monitors now also holds for a template's changes, and one on hiding devices on
  the network map also for the list of discovered devices.
- **From 19.2.0, a monitor group shows its uptime only to people with the
  permission Read Monitor Status Timeline.** Every built-in role that reads
  monitor groups has it. Give it to a custom role or an API key that misses it.
- **From 19.2.0, an incident that a privacy rule made private stays off the
  status page when it becomes public**, until somebody shows it there.
- **From 19.2.0, the changes that OneUptime records for a private incident or
  alert say less**: only that a fix or a runbook ran, where, when and how it
  ended. Everybody who reads the project's telemetry reads these changes. One
  recorded before still shows the command, or the runbook's title, until it is
  deleted a year after it was recorded.
- **From 19.2.0, fewer people see the calls of OneUptime AI among a Runner's
  jobs.** Where AI uses an MCP server through a Runner, a call is read by those
  who may read the investigation, conversation or fix it was made for. Calls
  from before the upgrade are not shown any more.
- **From 19.2.0, recording a pull request for OneUptime AI takes the permission
  to edit its repository.** This concerns only a script or an API key that
  creates them through `/api/ai-agent-task-pull-request`, and AI agents or
  Runners of your own making. Those can record them up to a day after their
  task ended, with an address that starts with `http://` or `https://`.
- **From 19.2.0, a browser can only send a form from the form's own page.** If a
  website of yours sends a OneUptime form with a script, it gets an error (403):
  link to the form instead, or send the request from your server. A form on a
  status page answers that page only.
- **From 19.2.0, an IP allowlist of blank lines lets nobody in**, as in the
  releases up to 18.7. 19.0.0 and 19.1.0 let everybody in. Only the API,
  Terraform or a workflow could save such a list. Enter the addresses, or clear
  the list to let everybody in: for a status page under **Access → More settings
  → IP Allowlist**, for a dashboard under **Sharing → More settings → IP
  Allowlist**. On a self-hosted server, this finds the status pages, and with
  `"Dashboard"` in place of `"StatusPage"` the dashboards:

  ```sql
  SELECT "_id", "projectId", "name" FROM "StatusPage" WHERE "deletedAt" IS NULL AND "ipWhitelist" <> '' AND "ipWhitelist" !~ '\S';
  ```

- **From 19.2.0, announcements of a deleted status page keep its labels.** Which
  labels a page had that was deleted before is not known any more. So whoever a
  label kept from its announcements can read them now: delete those that are not
  for everyone who may read the project's announcements.
- **From 19.2.0, `/status-page-api/master-page/<id>` no longer answers with
  `statusPage.slug`.** If a script of yours reads it, use the page's ID.
- **From 19.2.0, an upgrade goes on when it comes upon a record that it cannot
  read**, such as a monitor whose settings are nested several hundred levels
  deep. It leaves that one as it is, and its log says `A row cannot be read from
  the database`, with the record's ID: make it anew and delete the old one.
- **From 19.2.0, telemetry is stored under its own time for 400 days back.**
  Older logs, spans and profiles, and whatever is dated more than a day ahead,
  are stored as of their arrival: charts and monitors count them as today's, and
  the attribute `oneuptime.original_time` keeps the time that a log, a span or a
  profile came with. Older metrics are left out. To import an older history into
  a server of your own, first set `TELEMETRY_MAX_AGE_DAYS` to as many days as it
  goes back, up to 3,650, and take the setting back afterwards. Send the history
  in the order of its time: telemetry of very many past days at once is refused
  for a while (429).
- **From 19.2.0, no project takes all the places that a server has for the
  checks of monitors over telemetry.** A quarter is kept for projects that run
  few of them, so a server with a single project runs 19 such checks at once in
  place of 25. If checks come late after the upgrade, raise
  `TELEMETRY_MONITOR_EVALUATION_CONCURRENCY`.
- **From 19.2.0, OneUptime tells ClickHouse in which order to work a filter
  out.** With a ClickHouse of your own, version 24.10 or later knows all three
  settings that it sends for that: `allow_reorder_prewhere_conditions`,
  `enable_multiple_prewhere_read_steps` and `allow_hyperscan`. From an older
  one OneUptime reads without those it does not know, and says so in its log:
  upgrade ClickHouse then. A settings profile that makes one of the three
  constant has to let the user that OneUptime connects with change it, or
  ClickHouse refuses every read.
- **From 19.2.0, more things have a limit.** None is near what people use, but a
  script may pass one. Where the table says nothing else, it is refused then,
  and the message names the limit:

  | What | Limit |
  | --- | --- |
  | How long a kind of telemetry is kept | 3,650 days |
  | Log scrub rules that are on in a project, and trace scrub rules | 10,000 and 8 MB of each kind. With more, the project's logs or traces are refused (503) until some are off. |
  | A monitor step | 500 criteria, 1,000 filters, 10,000 characters a value |
  | A monitor over telemetry | 50 queries and 50 formulas, 50 attribute filters a query, 2,000 characters in a text it looks for, 384 MB for what one check reads (`TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK`). One over a limit is not judged until you change it: its log says so, and its owners are told after an hour. |
  | The **Timeout** and **Retries** of a DNS, DNSSEC, domain, external status page, SNMP or network device monitor | 15 minutes and 20 retries. A higher value counts as that. |
  | The texts that one request searches for | 8,192 characters together. A text counts once for each field it is looked for in. |
  | The patterns with wildcards in one filter on logs, traces or metrics | 20,000 characters together |
  | A filter in the API | 32 groups, 16 columns in a group, 256 KiB |
  | A source map | 1,000,000 JSON values. A larger one that is stored already no longer resolves stack traces. |
  | A name or ID in telemetry | 512 characters; the rest is cut off |
:::

## Upgrading from OneUptime 17 → 18

OneUptime 18 monitors XCP-ng: an agent beside Xen Orchestra adds each pool's
hosts, VMs and storage, with their pages, a monitor and alert templates. See
[XCP-ng](/docs/telemetry/xcp-ng). It also holds more of what a project's
members do to what their roles allow: the addresses a synthetic monitor's
browser loads, a sign-in with an address the identity provider has not
verified, and what a workflow, an API key or Terraform may write to runbooks,
code repositories, Runners and the project's secrets. Upgrade from 17 — if
you are still on 16, do 16 → 17 first.

### What you need to do for 18

1. **If a synthetic monitor checks an app inside your network, let its probe
   reach private addresses.** Set `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`
   on the probe that runs it, or `probes.<key>.allowPrivateNetworkMonitors`
   to `true` with the Helm chart, and restart the probe. A page on loopback,
   on a link-local address or at the cloud metadata endpoint is refused on
   every probe: point such a monitor at an address of the app its probe can
   reach.
2. **If your OpenID Connect provider says an address is not verified, change
   it before you upgrade.** OneUptime 18 signs nobody in with an address
   whose `email_verified` is `false`. Change the provider as
   [Email addresses your identity provider has not verified](/docs/identity/sso#email-addresses-your-identity-provider-has-not-verified)
   says.
3. **Give the API keys, Terraform configurations and workflows that write
   runbooks, code repositories, Runners or the project's secrets the
   permissions those writes take now.** The other changes below say which.

### Other changes in 18

These change how OneUptime behaves after the upgrade. Read them if your
self-hosted server must keep notification or run logs longer than 30 or 90
days, or the whole checks behind incidents and alerts longer than 90 days, a
synthetic monitor checks a private address, people sign in with OpenID
Connect or paste images into records, or API keys, Terraform or workflows
write runbooks, code repositories, Runners or the project's secrets, or a
master admin turned off ClickHouse's disk notification.

:::details Read the other changes in 18
- **From the release after 18.4.0, ClickHouse's disk tells the master admins
  when it is filling, on every self-hosted server, existing ones too.** Its
  notification, **Notify on high capacity** on the ClickHouse page of
  OneUptime Health, was off unless a master admin turned it on. It is on now
  by default, and **the upgrade turns it on where it was off**: OneUptime
  cannot tell a server whose admin turned it off from one whose admin never
  opened the page. Master admins get an email when a ClickHouse disk reaches
  the page's threshold (80% unless changed), another at 90%, and an outage
  notification by push and SMS at 90%, through the channels chosen under
  **Admin Dashboard → Settings → Notifications → Emails**. ClickHouse's disk
  is listed with the other limits under
  **Admin Dashboard → OneUptime Health → Capacity**, with its last 30 days and
  when it fills. They also get the email when a disk is forecast to fill
  within 14 days, however full it is, and the second one within 3 days. To
  stay unnotified, turn **Notify on high capacity** off again after the
  upgrade: it turns off the emails and the outage notification, and the disk
  still shows on the Capacity page. Automatic pruning stays off unless you
  turn it on. A new server can start with these set: see
  [ClickHouse Disk](/docs/self-hosted/clickhouse-disk).
- **A self-hosted server deletes notification logs after 30 days and run logs
  after 90 days, unless its admin keeps them longer.** Before 18, a
  self-hosted server kept for good every log of what its projects sent and
  ran, and PostgreSQL grew with each one. Notification logs are the emails,
  SMS, calls, push notifications, webhooks, and WhatsApp, Telegram and
  workspace messages; run logs are the workflow runs, on-call policy runs and
  the pages they sent, data pipeline runs and AI Logs. Now the daily purge
  deletes notification logs older than 30 days and run logs older than 90
  days, working through a large backlog over the following days; a workflow
  run or an on-call policy run still in progress is kept however old it is.
  To keep them longer, or forever, pick a longer length or Forever under
  **Admin Dashboard > Settings > Data Retention** right after the upgrade.
  OneUptime Cloud keeps its own lengths, as before. See
  [Data Retention](/docs/telemetry/data-retention).
- **Incidents, alerts and monitor status changes keep the whole check behind
  them for 90 days, then its summary, unless a self-hosted server's admin
  keeps it longer.** Before 18, each kept the whole check, response body and
  all, for as long as the record was kept: tens of kilobytes of PostgreSQL
  for each check of a Website monitor. Now an hourly job trims a check older
  than 90 days to its summary: the status code, response time and the
  criteria it matched. A check that is already small, as most API checks
  are, is left as it is, and a large backlog is worked through over the
  first days. **View Logs** then shows the summary, with a note that says
  why; **View Cause** reads as before. To keep checks whole longer, or
  forever, pick a longer length or Forever under
  **Admin Dashboard > Settings > Data Retention** right after the upgrade.
  PostgreSQL reuses the space a trimmed check frees, but does not give it
  back to the disk: for that, run pg_repack, or `VACUUM FULL`, which locks
  each table while it runs, on `MonitorStatusTimeline`,
  `IncidentStateTimeline`, `AlertStateTimeline`, `Incident` and `Alert`.
  OneUptime Cloud keeps checks whole for 90 days. See
  [Data Retention](/docs/telemetry/data-retention).
- **A synthetic monitor's browser reaches a private address only on a probe
  that allows it, and never loopback, link-local or cloud metadata
  addresses.** Before 18, a synthetic monitor's browser loaded any address
  its probe could reach, the cloud metadata endpoint that hands out a cloud
  VM's credentials among them. Everything the browser loads and every HTTP
  request of its script now go through the probe, which holds them to the
  private network policy API and Website monitors are held to: private
  addresses only where `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` is `true`, and
  loopback, link-local and cloud metadata addresses never. A navigation the
  probe refuses fails with its reason as the script's error, and the run's
  log names the refusal. See
  [Private Network Access](/docs/self-hosted/private-network-access).
- **Creating a runbook with steps that run takes the permission to change a
  runbook's steps.** A runbook's JavaScript, Bash, SSH and kubectl steps run
  on the project's Runners, an HTTP request step is sent with the secret
  runbook variables it names, and an AI step asks the project's LLM
  provider. Saving such steps already took `ProjectOwner`, `ProjectAdmin`,
  `RunbookAdmin` or `EditRunbook`, and creating a runbook with them now takes
  one of these too: anyone else's create is refused, and nothing is written.
  A runbook with manual steps, or none, is created as before. An API key or
  a Terraform configuration that creates runbooks with such steps needs one
  of those permissions now.
- **OpenID Connect sign-in refuses an email address the identity provider says
  it has not verified.** A global or project OpenID Connect provider that
  sends `email_verified` as `false`, or as something that is neither true nor
  false, signs nobody in with that address, on the web and in the mobile app:
  someone could have put another person's address, a master admin's
  included, on their own account at the provider. A provider that sends
  `true`, or no `email_verified` at all, as Microsoft Entra ID does, signs
  people in as before. authentik 2025.10 and later sends `false` for everyone
  with its default `email` scope mapping, and Keycloak sends it for people
  whose address it has not verified: change them as
  [Email addresses your identity provider has not verified](/docs/identity/sso#email-addresses-your-identity-provider-has-not-verified)
  says. Master admins with a password can still sign in with it meanwhile.
- **Workflows that run with the default permissions no longer change runbook
  variables, monitor secrets, BI tool connections or threat intel feeds.** A
  Project Member can build a workflow, and its steps act as a Project Admin,
  so such a step let them change what a runbook runs on your machines, or
  send a credential they can't read to a server of their choosing. The step
  is refused now: it takes its Error output, and the run log names the
  permission the change takes. A workflow that rotates one of these needs
  more than the default permissions: in its Settings, have it run as Project
  Owner, or as a custom role that holds that permission. See
  [What workflow steps can do](/docs/workflows/configuration#what-workflow-steps-can-do).
- **Only those who may write a runbook's steps that run set a code
  repository's commands or pick its Runner, and only those who may read a
  Runner's key choose one.** A repository's setup, build and test commands run
  on your own Runner, with its access. Setting, changing or removing them, or
  picking the repository's Runner, now takes `ProjectOwner`, `ProjectAdmin`,
  `RunbookAdmin` or `EditRunbook` beside the repository's own permissions:
  anyone else's write is refused, through the API, Terraform or a workflow
  that runs with the default permissions, and the Runner card in the
  repository's settings is locked for them. Creating a Runner with a key of
  your choosing, or changing a Runner's key, takes `ProjectOwner`,
  `ProjectAdmin` or `RunbookAdmin`, and creating a Runner answers with its key
  only to them. The commands a Runner runs for a project - Bash and kubectl
  steps, and a repository's commands - no longer see the Runner's own
  `ONEUPTIME_RUNNER_` settings. An API key or a Terraform configuration that
  sets these needs one of those permissions now. See
  [Code](/docs/ai/ai-agent).
- **A private image pasted into a record opens only for the person who added
  it and the people who may read a record that shows it.** The address of an
  image pasted into an incident, a note, a template, a custom field or a
  monitor's incident settings opened it for every member of the project. From
  18.1.0 it opens for the person who added it, and for the members who may
  read a record of the project that shows it, as their role and labels let
  them read that record: a member whose role reads only monitors no longer
  opens an incident's screenshot from its address, and anyone else gets the
  answer an image that does not exist gets. An image no record shows any
  more, edited out or its record deleted, opens only for the person who added
  it. Images your status pages show are shown to everyone, as before. See
  [Attachments on notes](/docs/incidents/notes-owners-and-feed#attachments-on-notes).
- **From the release after 18.1.0, an image pasted while the upgrade rolls out
  opens for the people who may read its record a day later.** A server of the
  release before, still running while the upgrade rolls out (on Kubernetes
  the old pods serve until each is replaced), does not record which records
  show the images it saves. So a record it saves with a newly pasted image
  shows that image only to the person who pasted it; on 18.1.0, until someone
  saves the record again. From the release after 18.1.0, a day after its
  Workers first start, Workers read again every record saved since shortly
  before 18.1.0, each kind of record once, and record the images each shows.
  From then on those images open for the people who may read the record,
  including what a server of the release before saved while an earlier
  upgrade to 18.1.0 rolled out. Nothing needs doing, but replace every server
  of the release before within that day: a record one saves after Workers
  have read its kind shows a newly pasted image only to the person who pasted
  it, until it is saved again.
:::

## Upgrading from OneUptime 16 → 17

OneUptime 17 lets Terraform and OpenTofu number a list in one apply. Five
lists are numbered by `order`: a status page's groups and its resources, an
on-call policy's escalation rules, an on-call schedule's layers, and the people
in a layer. Writing a row's `order` used to move it, the rows it passed
stepping aside. Terraform and OpenTofu number a list with one write per row, in
no set order, so an apply never settled: the next plan showed new differences,
two rows at one number among them. Writing `order` now places only its own
row, and moving a row is a request of its own. Upgrade from 16 — if you are
still on 15, do 15 → 16 first.

Terraform and OpenTofu need no change: the provider sends only the attributes
that changed, so the provider versions already released converge once the
server is upgraded. The next apply puts every row at the number configured,
and the plan after it is empty. Moving a row in the dashboard works as it did.

### What you need to do for 17

1. **If an API script moves a row by writing its `order`, have it send the
   move request instead.** A `PUT` of a row's `order` now places that row
   alone: the rows it passes no longer step aside. To move a row, send
   `POST /api/<resource>/<id>/move` with `{ "placeOfId": "<id>" }`. The row
   takes the place of the row named, the rows between them step one place
   towards where it was, and the list is numbered 1..n in its new order.
2. **If an API script adds a row in the middle of a list, have it create the
   row, then move it.** A row created at a number another row holds now
   shares that number with it, instead of pushing the rows from there down.
   Create the row without `order`, which puts it after the last row, then
   move it to the place of the row it goes before.

### Other changes in 17

These change how OneUptime behaves after the upgrade. Read them if you number
these lists through the API, Terraform or OpenTofu, or schedule maintenance
with recurring templates.

:::details Read the other changes in 17
- **Rows that share a number are read in the order of their IDs, and a gap in
  the numbers changes nothing.** Two rows of a list can share a number while
  an apply is under way, or for good if a configuration gives them one, and a
  deleted row now leaves its gap instead of the rows after it moving up.
  Groups and resources that share a number are shown in the order of their
  IDs, layers are ranked that way, and the people of a layer take their turns
  that way. An on-call policy pages two levels that share a number one after
  the other, in the order of their IDs: before 17, the second was never
  paged. A policy's next level is the first after the one it is on, never the
  one numbered one more.
- **A recurring maintenance template keeps its events' time of day when the
  clocks change, and a monthly one keeps its day of the month.** A
  template's next event was the one before plus a fixed number of
  milliseconds: a day was 24 hours and a month 30.4375 days. So a daily
  02:00 window ran at 01:00 for the winter in a time zone that changes its
  clocks, and a monthly window on the 1st moved to 31 January, then 2 March.
  A template now has a time zone (**Timezone**, on its **Recurring** step),
  and every event is its first event moved on whole days, weeks, months or
  years of that time zone's calendar. A new template starts on its creator's
  time zone. Every template that already exists gets **UTC**, the time zone
  its events were worked out in until now, so none of its upcoming hourly,
  daily or weekly events moves; a monthly or yearly template goes back to
  its first event's day of the month and time of day from its next event
  on. Events already created keep their times. Open each recurring template
  whose times were meant on a clock that changes for daylight saving time,
  pick that time zone, and check its next event: from then on, its events
  keep the first event's time of day there. The API and Terraform
  (`timezone`) take an IANA time zone name; a template created without one
  takes its creator's profile time zone, or UTC when an API key creates it,
  and a name that is not a time zone is refused. See
  [Recurring events](/docs/scheduled-maintenance/templates#recurring-events).
- **Network sites have owners, and the `Owned` scope narrows them.** A
  site's people and teams own the alert it raises when it is unhealthy, and a
  permission scoped to `Owned` - such as `ProjectMember` - now changes and
  deletes only the sites its people or their teams own, where it changed
  every site before. Sites are still read in full, so any of them can be
  picked for a device. Make the people who look after sites their owners, on
  a site's **Owners** page or with **Add Owner** in the **Sites** list's
  **Bulk Actions**. See [Network Sites](/docs/monitor/network-sites).
:::

## Upgrading from OneUptime 15 → 16

OneUptime 16 keeps more of the secrets it stores useless to whoever reads a
database dump or a backup, and keeps OneUptime AI's code work about a private
incident or alert to the people who may read the record. The keys and tokens
that probes, agents, collectors, devices, webhooks and identity providers
present to OneUptime are encrypted, and SCIM bearer tokens are stored hashed
and shown only when they are made. Webhook addresses and SNMP credentials are
encrypted too, and webhook logs keep only an address's host. Upgrade from 15 —
if you are still on 14, do 14 → 15 first.

The upgrade keeps the keys you have as they are, so a server of 15 still
running while it rolls out keeps checking them, and a day later Workers
encrypt or hash them in place. The upgrade to 16.0.0 encrypts the webhook
addresses and SNMP credentials you have as it runs; from the release after
16.0.0, the upgrade keeps them as written too, and Workers encrypt them a day
later. The probes, agents, devices, scripts, webhooks and identity providers
that use them keep working, with nothing to set up again.

### What you need to do for 16

1. **If Terraform or OpenTofu manages OneUptime, upgrade the provider with the
   server** (`terraform init -upgrade`: the provider's versions follow
   OneUptime's). A provider of 15 asks 16 for a SCIM connection's bearer
   token, which 16 no longer gives out, so `terraform plan` fails on every
   `oneuptime_status_page_scim`.
2. **Take the credentials 16 no longer gives out of your API scripts' reads.**
   A read whose `select` names a SCIM connection's `bearerToken` is refused:
   a SCIM bearer token is shown only by the request that creates its
   connection. A notification rule's read of its webhook's `webhookUrl`
   through `userWebhook` is refused too, as is a read of a network device's
   legacy `snmpV3Auth` by a key with only Viewer or Settings Viewer.
3. **Update your Runners with the server.** A Runner from before 16 is
   refused a fix pull request about a private incident or alert.
4. **Replace every server of 15 soon, and roll back only within a day.** A
   server of 15 still running during the upgrade refuses the keys made or
   reset on 16, and reads an encrypted webhook address or SNMP credential as
   a broken one, so the sends and polls that use it fail until it is
   replaced. A day after the upgrade, Workers encrypt or hash the keys stored
   before: rolled back after that, 15 cannot read them, so reset each key and
   give the new one to whatever used the old one. The upgrade to 16.0.0
   encrypts every webhook address and SNMP credential as it runs: rolled back
   from it at any time, 15 cannot read them, so enter them again, or restore
   the backup you took before the upgrade. From the release after 16.0.0, the
   upgrade leaves them as written, and Workers encrypt them a day later, as
   they do the keys. See [Other changes in 16](#other-changes-in-16).

### Other changes in 16

These change how OneUptime behaves after the upgrade. Read them if you use
SCIM, webhooks, SNMP, or OneUptime AI's code work on private incidents and
alerts.

:::details Read the other changes in 16
- **The keys presented to OneUptime are encrypted, and SCIM bearer tokens are stored hashed and shown only when they are made.**
  A probe's, a Runner's and an AI agent's key, telemetry ingestion keys, IoT
  device secrets, a monitor's secret keys, workflow and runbook webhook keys,
  a workflow's email key, status page embed tokens, data product badge
  tokens and subscribers' unsubscribe tokens were stored as they were
  written, so a database dump or a backup held every one. Now each is stored
  encrypted, and the pages that show one show it as before. A SCIM bearer
  token is stored as its hash: adding a connection, or
  **Reset Bearer Token**, shows it once, to copy then, and the API answers
  it only to the create and refuses a read whose `select` names
  `bearerToken`. Nothing that uses a key needs setting up again: probes,
  agents, collectors, devices, scripts, webhooks, badges and identity
  providers keep working with the key they have. The upgrade keeps every key
  as it was and adds the hash it is looked up by, so servers of the earlier
  release still running during the upgrade keep checking keys; a day later,
  Workers encrypt or hash the keys stored before, in place. A key made or
  reset during that day is stored protected at once, and a server of the
  earlier release refuses it until it is replaced. Rolled back after that
  day, the earlier release cannot read the protected keys: reset each one,
  and give the new one to whatever used the old one.
- **OneUptime AI's code work about a private incident or alert follows its
  owners too.** The Code tasks started from a private incident's or alert's
  investigation or from one of its fixes, their replies and their pull
  requests were listed to everyone who could read the repository's tasks.
  They are now read only by those who may read the record, in Code's lists,
  filters, searches and counts too, and once the record is deleted only by
  Project Owners and Project Admins. Opening a pull request from a private
  record, with **Open fix pull request** or
  **Open a pull request to the code** or for a postmortem's action item, now
  takes what approving its fixes takes, through the teams that own it, and
  on the record's page those buttons are locked saying why. A fix pull
  request about a private record no longer quotes the record's title or the
  investigation's analysis, since everyone with access to the repository
  reads it, and a Runner from before this release is refused such a fix:
  update your Runners. See
  [Private incidents, alerts and episodes](/docs/permissions/index#private-incidents-alerts-and-episodes).
- **Code work that carries a private incident or alert follows its owners
  too.** A Code task asked with a private incident or alert as context, one a
  reply added one to, a postmortem action item's task, and a pull request
  OneUptime AI opened from a private record's AI conversation or from Ask AI
  asked about one were read by everyone who could read the repository's
  tasks and pull requests. They are now read only by those who may read
  every record they carry. The upgrade links the tasks and pull requests that
  exist, from what they kept, except a pull request opened from Ask AI, which
  is read as before. The request for a private incident's action item now
  names the incident only by its number. See
  [Private incidents, alerts and episodes](/docs/permissions/index#private-incidents-alerts-and-episodes).
- **Production reviews, pull requests from chats and the fix panels follow
  private records too.** A production review stored before an incident on it
  was made private now lists that incident only to those who may read it. A
  pull request OneUptime AI opens from a chat also carries the private
  incidents and alerts the chat opened one by one or quoted from a list. An
  exception's fix, an investigation's fix pull request, a trace's performance
  fix, a fix's pull request to the code, and the fix under way for an AI
  insight or for a function in Profiles now say a task is hidden when it
  carries a private record you can't open, instead of showing its progress
  and pull request. See
  [Private incidents, alerts and episodes](/docs/permissions/index#private-incidents-alerts-and-episodes).
- **Webhook addresses and SNMP credentials are stored encrypted, and logs
  keep a webhook's address by its host.** A Slack, Microsoft Teams or Discord
  webhook carries its secret in its address, and an SNMP community string or
  v3 key opens the device it belongs to, so a database dump or a backup held
  them ready to use. Now the addresses of status page subscribers' Slack,
  Microsoft Teams and webhook subscriptions, of webhook notification methods,
  of OpenStack project notices and of custom notification channels, a
  channel's signing secret, and the SNMP credentials of network devices and
  discovery scans are stored encrypted. The upgrade to 16.0.0 encrypts the
  ones you have as it runs, and the release after it a day after the
  upgrade, as the next note says; every notification, poll, sweep and import
  goes on using them as written. A project's webhook logs keep only an
  address's scheme and host (`https://hooks.slack.com/•••`), the logs from
  before the upgrade included, and an on-call log names the webhook a page
  was sent to rather than its address. Upgrading to 16.0.0, a server of the
  earlier release still running during the upgrade reads an encrypted
  address or credential as a broken one, so its sends and polls fail until
  it is replaced, and what it saves meanwhile is stored as written until it
  is next saved, or until the release after 16.0.0 encrypts it.
- **From the release after 16.0.0, webhook addresses and SNMP credentials are
  encrypted a day after the upgrade, so a server of 15 keeps using them while
  it rolls out.** Upgrading from 15 to such a release, the upgrade leaves the
  ones you have as they were written: a server of 15 still running while it
  rolls out (on Kubernetes the old pods serve while the migrations run) keeps
  sending notifications and webhooks with them and polling devices. A day
  later, Workers encrypt each one in place, those that server saved meanwhile
  included, and keep only the host of a webhook address it logged. An
  address or credential saved during that day is stored encrypted at once,
  and a server of 15 cannot use it until it is replaced. Rolled back within
  that day, 15 reads every address and credential stored before the upgrade;
  rolled back after it, it cannot read them: restore the backup you took
  before the upgrade, or enter each one again. On an install that upgraded
  to 16.0.0, which encrypted them as it ran, the release after leaves every
  ciphertext as it is, and Workers encrypt the ones a server of 15 saved as
  written while 16.0.0 rolled out. Workers also encrypt the credentials and
  certificate keys that a server of 14 saved as written while the upgrade to
  15 rolled out. A network device whose SNMP v3 credentials were only in its
  legacy `snmpV3Auth` object is walked again, not only pinged: the upgrade to
  the release after 16.0.0 moves them into the device's v3 fields, where its
  settings show them. A project's Twilio auth token can be up to 500
  characters long again: one longer than about 350 was refused.
- **A new on-call rule made through the API or with Terraform starts on Key
  updates only.** A Slack, Microsoft Teams or Mattermost notification rule for
  on-call policies started on who is on call now and when nobody is only when
  it was made on its rules page; one made through the API or with Terraform
  without `updatesToPost` posted every update. Now it starts on
  `["OnCallNow", "NobodyOnCall"]` there too, and an edit that leaves
  `updatesToPost` out keeps the updates the rule posts, so a Terraform
  configuration that never sets it does not turn a rule to every update at
  its next change. Rules that exist are not changed. To post every update from
  a new rule, send `"updatesToPost": null`. See
  [On-call messages](/docs/workspace-connections/slack#on-call-messages).
- **The background check of Incoming Request monitors reads only the request
  as it came.** An Incoming Request monitor keeps its latest request twice
  since 14.0.106: as it came, which the check that runs every 30 seconds
  judges again, and as the overview, the API and every other reader get it,
  with secrets and personal data masked. The check read both, so that during
  an upgrade it still judged, and masked, a request that a server older than
  14.0.106 had kept once, as it came. It now reads the request as it came
  alone, one copy where it read two, and judges it as before. Upgrading from
  15 needs nothing: every release since 14.0.106 keeps each request both
  ways.
:::

## Upgrading from OneUptime 14 → 15

OneUptime 15 keeps the secrets it stores useless to whoever reads a database
dump or a backup, and keeps private incidents, alerts and episodes to the
people who own them. The master API key and a project's API keys are stored
hashed and shown only when they are made, and the credentials a project saves
for mail, chat apps, webhooks and custom domains are encrypted and can no
longer be read back. Paging, runbooks and fixes about a private record take
their permission from its owners, and workflows no longer act on private
records. Upgrade from 14 — if you are still on 13, do 13 → 14 first.

The upgrade hashes the keys and encrypts the credentials you have, so the
scripts, integrations and chat apps that use them keep working, with no
change.

### What you need to do for 15

1. **If you read the master API key from the Admin Dashboard, copy it before
   you upgrade.** From 15 on, the page no longer shows the key, and making a
   new one stops the old one. A key you keep in a secret manager needs
   nothing.
2. **If Terraform or OpenTofu manages OneUptime, upgrade the provider with the
   server** (`terraform init -upgrade`: the provider's versions follow
   OneUptime's). A provider of 14 asks 15 for credentials it no longer gives
   out, so `terraform plan` fails on every `oneuptime_smtp_config` and on
   status page, dashboard and form domains, and the provider loses the
   `api_key` of the API keys it created at its next refresh.
3. **Take the credentials 15 no longer gives out of your API scripts' reads.**
   A read whose `select` names a project SMTP config's `password`,
   `clientSecret`, `amazonSesSecretAccessKey`, `sendgridApiKey`,
   `mailgunApiKey`, `postmarkServerToken` or `resendApiKey`, or a custom
   domain's `customCertificateKey`, is refused. An API key is shown only by
   the request that creates or resets it.
4. **If the server reaches the internet through a proxy, let the proxy reach
   your identity provider, calendars, MCP servers and backup storage.** OIDC
   single sign-on, external calendars, MCP servers and backups now use the
   proxy set in `HTTPS_PROXY`, `HTTP_PROXY` or `ALL_PROXY`, as the server's
   other connections over HTTP do. List the hosts the proxy cannot reach, such
   as a Keycloak, an Exchange server or a MinIO on your own network, in
   `NO_PROXY`. See
   [Other outbound connections](/docs/self-hosted/private-network-access#other-outbound-connections).
5. **Check the criteria of Incoming Request monitors whose senders post plain
   text.** 15 reads a `text/plain` body that is not JSON as its text, where
   14 read it as `{}`, so under the default criteria such a monitor goes
   offline, and opens an incident, when the text contains `error`:
   `backup failed: error 42`, but also `0 errors`. A workflow's request body
   is the text now too. See
   [Sending a request body](/docs/monitor/incoming-request-monitor#sending-a-request-body).
6. **Give the teams that own private incidents, alerts and episodes the
   permissions their members page and run runbooks with, and move workflows
   off private records.** Paging about a private record, running a runbook on
   it and acting on a fix OneUptime AI proposed for it now take their
   permission from the teams that own it and the people named as its owners,
   and workflow steps no longer see or change a private record. See
   [Other changes in 15](#other-changes-in-15).
7. **Replace every server of 14 soon.** The upgrade to 15 encrypts, in place,
   the credentials a project saved for mail, chat apps and webhooks, and
   custom domains' certificate keys (from a 14 release before 14.1, the
   server's own mail, SMS and call credentials too, and from one before
   14.0.56 a project's Twilio auth token). A server of 14 still running
   meanwhile reads them as broken values, so the email, SMS, calls, chat
   messages and webhooks it sends fail, and a custom domain it serves can
   lose its HTTPS, until it is replaced: on Kubernetes the old pods serve
   until the new ones are ready, and with `migrate.hook: true` through every
   migration as well. Rolled back to 14, the server cannot read them: restore
   the backup you took before the upgrade, or enter them again.

### Other changes in 15

These change how OneUptime behaves after the upgrade. Read them if you use the
master API key, project API keys or Terraform, or private incidents, alerts
and episodes.

:::details Read the other changes in 15
- **The master API key is stored hashed, and shown only when it is made.**
  The key has root access to every project, and it was stored as it was
  written, so a database dump or a backup held a working key. Now only its
  hash is stored, and the upgrade hashes the key you have: the scripts and
  integrations that use it keep working, with no change.
  **Admin Dashboard > Settings > API Key** no longer shows the key: it says
  whether one is set, and **Create Key** or **Reset Key** shows a new key
  once, to copy then. If you read the key from that page rather than keep it
  in a secret manager, copy it before you upgrade: afterwards **Reset Key**
  makes a new one, and the old one stops working. A new key works at once,
  and **Enabled** turns it off. The API no longer reads `masterApiKey` back,
  and refuses a key written to it. Rolled back to an earlier release, the
  page shows the key's hash, which is no key: generate a new key there.
- **A project's API keys are stored hashed, and each is shown only when it is made.**
  A key was stored as it was written, so a database dump or a backup held a
  working key for every project. Now only its hash is stored, and the
  upgrade hashes the keys you have: the scripts, integrations and Terraform
  configurations that sign in with them keep working, with no change.
  **Project Settings → Advanced → API Keys** shows a new key once, when it
  is created or reset, to copy then, and says how each key ends in its
  place. The API no longer reads a key back: the create answers it once,
  and `POST /api-key/:id/reset-key` makes a new one. If Terraform or
  OpenTofu manages your API keys, upgrade the provider with the server: it
  keeps `api_key` in state from the create, where an earlier provider clears
  it at its next refresh, and an imported key, like the `oneuptime_api_key`
  data source, has none. A server of the earlier release still running
  during the upgrade refuses the keys once they are hashed, until it is
  replaced. Rolled back to an earlier release, each key is replaced by a
  new one, shown on its page: give it to whatever used the old one.
- **What is done about a private record follows its owners too, and workflows
  don't act on private records.** Paging about a private incident, alert or
  episode (**Execute On-Call Policy**, **Page now**, and paging from Slack,
  Microsoft Teams, Mattermost or OneUptime AI), starting a runbook linked to
  it or moving that run along, and approving, dry-running or dismissing a fix
  OneUptime AI proposed for it now take their permission from the teams that
  own it, the people named as its owners, or Project Owners and Project
  Admins, as a change of it does. Anyone else is refused with the reason, and
  on the record's page those buttons are locked saying why. Its on-call policy
  runs, runbook runs and fixes, and the logs of the email, SMS, calls, push
  notifications, WhatsApp, Telegram, Slack and Microsoft Teams messages,
  webhooks and AI requests about it, are now read only by those who may read
  it. Workflow steps no longer see or change a private record, nor anything of
  one, and a workflow no longer starts on one. Give the teams that own private
  records the paging and runbook permissions their members should act with,
  and move what a workflow did with private records to a person, or to the
  record's own on-call and notification rules. See
  [Private incidents, alerts and episodes](/docs/permissions/index#private-incidents-alerts-and-episodes).
- **Runbook runs and fixes go with their incident or alert, and other records
  show a private one only to those who may read it.** Deleting an incident or
  an alert now deletes its runbook runs and the fixes OneUptime AI proposed for
  it, as it already deleted its notes, on-call policy runs and logs, however it
  is deleted. The upgrade deletes the runbook runs and fixes that had already
  outlived their incident or alert: each fix that names neither, the runs those
  fixes started, and the runs a runbook rule or auto-remediation started that
  name no incident, alert or maintenance event. A record that names a private
  incident, alert or episode without being part of it, such as a Data Security
  issue, a security case, a form submission or a session replay, now shows
  that record's title and other fields only to those who may read it. The
  commands a Runner ran for a runbook run or a fix about a private record,
  with what they printed, are now read only by those who may read the record,
  and those of a deleted fix only by Project Owners and Project Admins. The
  commands OneUptime AI ran for a chat are now read only by the person who
  asked, and those of an investigation about a private record only by those
  who may read the record. See
  [Private incidents, alerts and episodes](/docs/permissions/index#private-incidents-alerts-and-episodes).
:::

## Upgrading from OneUptime 13 → 14

OneUptime 14 splits the app into two editions, and the image you pull decides
which one you run. The **Community Edition** (Apache-2.0, the `release` and
`<version>` tags) includes SAML SSO, OpenID Connect, global SSO and "Require
SSO to sign in". It does not contain the repository's `ee/` directory, so SCIM
provisioning, team compliance settings, audit logs, the Admin **Health**
dashboards and the Admin **Query Console** are not in that image at all. The
**Enterprise Edition** (the `enterprise-release` and `enterprise-<version>`
tags) contains them, and checks an Enterprise license while it runs, which
OneUptime 13 never did. Single sign-on does not depend on that license.

[Community and Enterprise Edition images](#community-and-enterprise-edition-images)
above is the reference for the change: what each edition contains, what to set
on each deployment path, and what the license does. This section is the upgrade
itself. Upgrade from 13 — if you are still on 12, do 12 → 13 first.

Nothing is deleted on either edition. Single sign-on works the same on both:
your SSO and OIDC configuration and your "Require SSO to sign in" settings carry
over as they are. Your SCIM configuration and the audit logs recorded so far
stay in the database. The Community Edition simply does not serve them, and
switching editions needs no migration in either direction.

### What you need to do

1. **Decide which edition this install runs.** If you use SCIM provisioning,
   team compliance settings or audit logs, or you want the Admin **Health**
   dashboards, that is the Enterprise Edition. Otherwise nothing here needs a
   decision: the Community Edition is what you already have, and it includes
   SAML SSO and OpenID Connect.
2. **On Helm, set the edition in your values file:** `image.type:
   enterprise-edition` (the default is `community-edition`). Leave `image.tag`
   alone — the chart adds the `enterprise-` prefix itself, so `image.tag:
   release` pulls `oneuptime/app:enterprise-release`. This value is not new. If
   you already run `enterprise-edition`, there is nothing to change: the tag you
   already pull now contains `ee/`.
3. **On Docker Compose, set `APP_TAG=enterprise-release`** (or
   `enterprise-<version>` to pin a release) in `config.env`. `APP_TAG=release`
   is the Community image. This is the one thing that stops a 13 install: on 13
   a Compose Enterprise install was `APP_TAG=release` plus
   `IS_ENTERPRISE_EDITION=true`, and that combination now **refuses to start**
   rather than coming up as the Community Edition with SCIM provisioning and
   audit logging silently stopped. `npm run update` rewrites `APP_TAG` for you
   while `IS_ENTERPRISE_EDITION=true` (`release` becomes `enterprise-release`, a
   pinned `13.0.8` becomes `enterprise-13.0.8`) and prints what it changed. If
   you pull images by hand instead, set `APP_TAG` yourself first.
4. **On the Enterprise Edition, activate a license.** An install with no license
   gets a 14-day trial, counted from its first start of the Enterprise Edition —
   for an upgrade that is the day you upgrade, not the day you first installed
   OneUptime. A master admin activates it on Settings > License in the Admin
   Dashboard; air-gapped installs activate with a signed token instead.
   See [Licensing](/docs/self-hosted/enterprise#licensing).
5. **If this install will run the Community Edition while your identity
   provider deprovisions users through SCIM, review who has access before you
   upgrade.** SCIM deprovisioning stops, so the people you remove at your
   identity provider keep their OneUptime accounts, and unless "Require SSO to
   sign in" applies to them, anyone who can still reach such an account's mailbox
   can set a password with "Forgot password" and sign in. Remove those users
   first:
   [Switching from Enterprise to Community](/docs/self-hosted/enterprise#switching-from-enterprise-to-community).
6. **If you monitor IPv6 addresses with Ping, Port or SSL monitors, re-save
   those monitors after the upgrade.** Destinations saved before 14 may have been
   stored truncated — see [IPv6 Ping, Port and SSL monitors](#ipv6-ping-port-and-ssl-monitors).
7. **If OneUptime AI fixes code in your repositories, keep the global Runner
   on.** It now takes the AI code fixes the shared Runner did, and Docker
   Compose's `runner` service and the chart's `runner` deployment are gone. If
   you set `GLOBAL_RUNNER_REPLICAS=0` or `globalRunner.enabled: false`, turn it
   back on, or [pick a Runner of your own](/docs/ai/ai-agent#pick-the-repositorys-runner)
   for those repositories in Code. On Helm, remove `runner:` from your values
   and move `runner.keda` to `globalRunner.keda`.

### Editions: what changed, and what did not

| | Until 13 | From 14 |
| --- | --- | --- |
| Enterprise code | in every image; `IS_ENTERPRISE_EDITION=true` switched it on | in `ee/`, and only in the `enterprise-` images |
| Helm selector | `image.type` | `image.type` — unchanged, but the images now differ |
| Compose selector | `IS_ENTERPRISE_EDITION=true` | `APP_TAG=enterprise-release` |
| Enterprise license | never checked while running | checked at startup and once a day |
| SSO and OIDC endpoints | the same paths in both editions | the same paths in both editions, whatever the license state |
| SCIM endpoints | the same paths in both editions | the same paths on Enterprise; `404` on Community |
| Your enterprise configuration | stored, enforced | stored either way, enforced on Enterprise |

One migration runs: a nullable `enterpriseEditionFirstSeenAt` column on the
single-row `GlobalConfig` table, which is instant. There is no ClickHouse
migration, nothing is dropped, and no migration is needed to switch editions in
either direction.

### The license timeline on the Enterprise Edition

- **An install with no license** runs a 14-day trial, counted from the first
  start of the Enterprise Edition. Every enterprise feature works during it, and
  the edition label warns before it ends. The trial is for evaluation:
  production use of the Enterprise Edition requires a subscription under the
  OneUptime Enterprise License.
- **A license that expires** gets a 30-day grace period from its expiry date,
  during which every enterprise feature works and the edition label warns.
- **After the trial, or after that grace period**, until a license is activated:
  your identity provider's SCIM requests are refused and audit logging stops
  recording. Enterprise configuration becomes read-only — you can still view
  and delete it and reset a SCIM bearer token, which is what an incident
  needs — and the Admin Health dashboards and Query Console are locked.
- **Nothing is deleted, and core monitoring is never affected.** Monitors,
  alerts, incidents, on-call, status pages and telemetry are outside the
  license, and so is sign-in: SSO and OIDC sign-in, "Require SSO to sign in" and
  password sign-in for every user, master admins included, work the same in
  every license state. Activating a license restores SCIM provisioning and
  audit logging with the configuration you already have, without a restart.
- **A license key you already have is accepted**, as an "unverified" license: its
  expiry date and seat limit come from what the license server has already told
  this install, and it gets the same 30-day grace period after that expiry.
  Licenses issued from now on are signed and verified by the app itself. You do
  not need a new key for this upgrade.
- **A key whose expiry this install never recorded** keeps working through the
  trial rather than stopping. The license server writes the key and the expiry
  date separately, so an install can hold a key it was never told an expiry
  for. That install is treated exactly like one with no license: every
  enterprise feature works during the 14-day trial counted from the first start
  of the Enterprise Edition, and after the trial the same things stop as above.
  The seat limit is not enforced while the license is in this state, because the
  license record this install holds is already incomplete. A master admin
  re-activating the license on Settings > License, or the daily license sync
  fetching the expiry from oneuptime.com, restores it without a restart.

See
[When a license expires or is missing](/docs/self-hosted/enterprise#when-a-license-expires-or-is-missing)
for the full state table.

### Docker Compose: pick the image tag

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **`npm run update` moves `APP_TAG` while `IS_ENTERPRISE_EDITION=true`**, to
  the Enterprise image of the same release, and prints what it changed. It keeps
  your comments and quoting, leaves an `APP_TAG` that is already an
  `enterprise-` tag alone, and changes nothing on a second run.
- **Pulling images by hand skips that**, and the App then exits at startup with
  an error naming exactly what to set: `APP_TAG=enterprise-<version>` to keep
  the Enterprise Edition, or `IS_ENTERPRISE_EDITION=false` to run the Community
  Edition.
- **To move to the Community Edition deliberately**, set `APP_TAG=release` and
  `IS_ENTERPRISE_EDITION=false`. Read point 5 above first if your identity
  provider deprovisions users through SCIM.
- Nothing else in `config.env` has to change for this release.

### Helm: pick the image type

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **An install already on `image.type: enterprise-edition` needs no values
  change.** The chart has prefixed the tag for a long time; what is new is that
  the `enterprise-` images contain `ee/`. The license applies to it from this
  release, per the timeline above.
- **`image.tag: release` is the default**, so a chart left on the floating tag
  moves to 14 on its next upgrade with no values change at all. If that install
  has SCIM configured on `community-edition`, set `image.type:
  enterprise-edition` in the same upgrade.
- **`IS_ENTERPRISE_EDITION` is still emitted by the chart**, derived from
  `image.type` so the two can never disagree. It gates nothing. Forcing it to
  `true` through `extraEnv` on a Community image only makes the App refuse to
  start. Never set `ONEUPTIME_EDITION` through the chart.
- **Chart probes honor `probes.<key>.allowPrivateNetworkMonitors` again**
  ([#3879](https://github.com/OneUptime/oneuptime/issues/3879)). Nothing changes
  unless you set it — it still defaults to `false` — and it applies to monitors
  from every project on the instance, because chart probes are global probes.
  Loopback, link-local and `169.254.169.254` stay blocked whatever you set.

### Other changes in 14

These change how OneUptime behaves after the upgrade, and most need no
action. Read them if you use custom roles or API keys built from single
permissions, custom incident, alert or maintenance states, Terraform or the
API, SSO, or the Slack and Microsoft Teams apps, or if your server has no
working mail server.

:::details Read the other changes in 14
- **OTLP ingest acknowledges a batch only after the queue accepts it.** 13
  replied `200` first and enqueued afterwards, so a batch the queue rejected was
  lost silently. 14 answers `503` with `Telemetry queue unavailable. Please
  retry.` instead, and the gRPC endpoint returns `UNAVAILABLE`; both are
  retryable, and exporters retry. This applies to logs, metrics, traces and
  profiles. No action is needed, but exporter-side retries and queue
  backpressure are now visible where data used to disappear — worth knowing if
  you size ingest capacity.
- **The Admin Dashboard Health dashboards and the Query Console need the
  Enterprise Edition**, along with the PostgreSQL and Valkey health alerts. On
  13 they came with `IS_ENTERPRISE_EDITION=true` alone, so this is a visible
  loss for a Community install that used them. ClickHouse capacity monitoring
  and pruning, migration status, global probes and the support bundle are in
  both editions.
- **HTTPS monitors that reach an IP address through a probe's proxy work
  again.** The probe used to send the IP as the TLS server name, which is not a
  valid server name and which Node refuses outright, so a monitor on
  `https://<private IP>` from a global probe with
  `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` failed its handshake. The probe now
  omits the server name for an IP target and checks the certificate against the
  IP itself. Hostname targets are unchanged.
- **The `oneuptime` CLI reports its real version** for `--version` instead of a
  placeholder.
- **A new alert or episode starts in the state its create names.** The API,
  Terraform (`current_alert_state_id`, `current_incident_state_id`) and
  workflows can name the state an alert, an alert episode or an incident
  episode starts in, as the dashboard's **Initial State** field does. Before,
  that state was replaced with the project's created state; a Terraform config
  that set it got a different value back than it planned. A create that names
  no state still starts in the created state, and a state of another project
  is refused. See
  [The state a new record starts in](/docs/api-reference/api-reference#the-state-a-new-record-starts-in).
- **A record created already acknowledged or resolved pages no one.** An
  incident, alert or episode created in a later state — through **Initial
  State**, a template's initial state, the API, Terraform or a workflow — no
  longer runs its on-call policies; its feed says so instead. One created
  resolved is also no longer grouped into an episode, remediated,
  investigated by OneUptime AI, or given a Slack or Microsoft Teams channel,
  and an incident created resolved leaves its monitors' status and
  monitoring alone and starts no SLA. One created acknowledged starts its
  SLA already responded to. Records created in the created state, as every
  monitor-opened one is, are unchanged. See
  [Declared already acknowledged or resolved](/docs/incidents/declaring-incidents#declared-already-acknowledged-or-resolved).
- **A state after your resolved state counts as resolved everywhere.** An
  incident, alert or episode in a state you placed after the resolved state
  — a **Closed** state below **Resolved**, say — used to count as resolved
  in some places and as open in others. Every one of them now asks one
  rule: the project's resolved state, and every state after it, is
  resolved. Records in such a state leave the **Active Incidents** and
  **Active Alerts** lists and their side-menu counts, the incident and
  alert lists on dashboards, the active episodes and the mobile app's
  lists of open records; Slack and Microsoft Teams summaries count them as
  resolved, and status page timelines show such a row as resolved. A
  monitor or an SLO burn-rate rule whose incident or alert sits in such a
  state opens a new one the next time it fires, where it used to take the
  old one for still open. Moving an incident straight into such a state
  resolves it as **Resolved** does, and moving one on from **Resolved** no
  longer reopens an episode or starts a new SLA for the incident. Projects
  whose custom states all sit above the resolved state see no change. See
  [The Active Incidents list](/docs/incidents/states-and-severities#the-active-incidents-list).
- **A state after your acknowledged state counts as acknowledged
  everywhere.** An incident, alert or episode in a state you placed
  between your acknowledged and resolved states — an **Investigating**
  state below **Acknowledged**, say — already stopped on-call paging, but
  the mobile app and Microsoft Teams still offered **Acknowledge** for it,
  and acknowledging an alert or an episode in it (from Teams, Slack or an
  on-call page) moved it back to **Acknowledged**. Every one of them now
  asks one rule: the project's acknowledged state, every state after it,
  and a resolved state count as acknowledged. **Acknowledge** is no longer
  offered for such a record anywhere, and acknowledging one is refused
  ("... is already acknowledged.") instead of moving it back; a responder
  acknowledging their page for it just completes the page. Moving a record
  straight into such a state now marks the incident's SLA responded —
  where it used to stay unresponded until the incident was resolved, which
  could breach the response target — and counts as its acknowledgement in
  the time to acknowledge on the overview, the **Time to Acknowledge**
  metric, measurements and the MTTA in Slack and Microsoft Teams summaries.
  A record resolved without being acknowledged now counts as acknowledged
  when it was resolved, as the overview already showed it. **Acknowledged**
  list filters show the records in such states too, and the **Time in
  State** metric's `isAcknowledgedState` attribute is `true` for them.
  Projects whose custom states all sit above the acknowledged state see no
  change. See
  [What acknowledging does](/docs/incidents/states-and-severities#what-acknowledging-does).
- **Episodes move through their states by the rule incidents and alerts
  follow.** An incident or alert episode could be moved back up its list of
  states — a resolved episode back to **Acknowledged**, say — from the
  dashboard's state timeline, Slack, Microsoft Teams, the API or Terraform,
  and the move went on to its incidents or alerts. Now a move into a state
  earlier in the order than the episode's current one is refused with the
  error an incident gets ("Episode cannot transition to Acknowledged state
  from Resolved state because Acknowledged is before Resolved in the order
  of incident states."), and nothing changes. A grouping rule's **Reopen
  recently resolved episodes** still reopens an episode, as OneUptime's own
  move. To put right a state set by mistake, delete its row from the
  episode's state timeline, as for an incident; the episode goes back to
  the state of its latest remaining row, and deleting the row that
  resolved it clears its resolved time. An episode moves each of its
  incidents or alerts only where theirs would move: one already in that
  state, or past it, is left where it is.
- **A write of a record's current state follows the same rule.** Updating
  an incident's, alert's, episode's or maintenance event's
  current state through the API or Terraform (`currentIncidentStateId`,
  `currentAlertStateId`, `currentScheduledMaintenanceStateId`) is refused
  before anything is saved when it moves the record back up its list,
  with the same error. Before, the write landed on the record and the
  state timeline then refused it, leaving the record in a state its
  timeline never held. Writing an incident episode's state now records it
  on the episode's state timeline and moves its incidents, as writing an
  alert episode's already did. A Terraform plan that sets an earlier state
  fails at apply; set states in their order, or change the state with a
  state timeline row.
- **Change State in Slack and Microsoft Teams offers only the states a
  record may move into next.** A record in the last state it can reach is
  answered "There is no later state to move this incident to." instead of
  a form whose every choice would be refused. The **Change state to** menu
  in the dashboard header asks the same rule.
- **The error for a maintenance event moved back up its list
  reads like the others:** "Scheduled Maintenance cannot transition to
  Scheduled state from Ongoing state because Scheduled is before Ongoing in
  the order of scheduled maintenance states." (it said `ScheduledMaintenance`
  and `scheduledMaintenance states`). A script that matched the old text
  needs the new one. See
  [Order is a real constraint](/docs/incidents/states-and-severities#order-is-a-real-constraint-not-a-display-preference).
- **Resolving an incident gives back only the monitors it holds.**
  OneUptime now records whether an incident holds its monitors' status. An
  incident resolved once already and then reopened no longer returns its
  monitors to operational when it is resolved again, so a status they got
  in between — from their probes, maintenance or set by hand — stays;
  editing its monitors, or the status it puts them in, while it is open
  makes it hold them again. Incidents from before the upgrade give their
  monitors back on their next resolve, as they always did. See
  [What resolving does](/docs/incidents/states-and-severities#what-resolving-does).
- **An incident's or alert's episode is set by the episode's members
  only.** `incidentEpisodeId` and `alertEpisodeId` (and the `incidentEpisode`
  and `alertEpisode` relations) are read-only. The API, Terraform
  (`incident_episode_id`, `alert_episode_id`), the MCP tools and workflows
  could write them without adding the record to the episode: the episode's
  overview then listed an incident or alert its **Members** page did not, and
  one created with an episode set was never grouped. A create or update that
  sends one is now refused, with a message pointing at the episode's members:
  add the record with `POST /api/incident-episode-member` (or
  `/api/alert-episode-member`) and delete that member to take it out, and the
  episode reference follows. Reading it is unchanged. A Terraform
  configuration that sets `incident_episode_id` or `alert_episode_id` must
  drop it once you upgrade the provider, which only reads them now; the
  `oneuptime_incident_episode_member` and `oneuptime_alert_episode_member`
  resources manage membership. See
  [The episode an incident or alert is in](/docs/api-reference/api-reference#the-episode-an-incident-or-alert-is-in).
- **New incoming call escalation rules ring for 20 seconds, not 30.** Many
  phones send an unanswered call to voicemail within 30 seconds, and a
  voicemail that answers ends the call there instead of moving it on to the
  next rule. The dashboard's **Ring for (in seconds)**, the API
  (`escalateAfterSeconds`) and the Terraform provider
  (`escalate_after_seconds`) now start a new rule at 20. Rules that already
  exist keep the ring time they have: the upgrade changes only the column's
  default. A Terraform configuration that leaves `escalate_after_seconds` out
  will plan `30 -> 20` for the rules it manages once you upgrade the provider;
  set `escalate_after_seconds = 30` to keep 30. See
  [Incoming Call Policy](/docs/on-call/incoming-call-policy).
- **Slack and Microsoft Teams summaries keep their time of day when the
  clocks change.** A summary now has a time zone, and its schedule is read
  on that clock. Until now it was read in UTC, so a summary set for 09:00 in
  Berlin went out at 08:00 there once the clocks went back. The upgrade
  gives each existing summary the time zone in its creator's profile, the
  clock the dashboard showed them, or UTC when it has no creator with one
  (an API key made it), which is what it was read in until now. No next
  send moves during the upgrade; from its next send on, a summary that had
  drifted an hour goes back to its first summary's time of day, and a
  monthly summary on the 29th to 31st no longer slides to the 28th. The
  API and Terraform (`timezone`) take an IANA time zone name; a summary
  created without one takes its creator's profile time zone, or UTC when
  an API key creates it, and a name that is not a time zone is refused.
  See [Summaries](/docs/workspace-connections/slack#summaries).
- **An incident's or alert's "updated" feed entry records only what
  changed.** Saving the **Incident Details** card after changing only the
  title, or an API client, a workflow or a script writing an incident or
  an alert back as it is, used to add an entry repeating the title,
  description, root cause, remediation notes and labels it carried — posted
  to the incident's or alert's Slack and Microsoft Teams channels too — and
  every write that carried the labels or the **Send reminders** switch
  started the reminder interval over, even when nothing changed, so an
  incident that was edited often kept putting its reminders off. Now each
  line is written for a value that changed, and nothing for a save that
  changed nothing; the reminder rule is matched again, and the interval
  starts over, only when the severity or the labels change or **Send
  reminders** is flipped. Text that reads the same counts as the same
  (line endings and the spaces around it aside), and labels as the same
  set in any order. Alerts now also record a root cause changed on its own
  page, which they used to drop unless the title changed with it, and a
  description, root cause or remediation notes that was cleared. Taking
  every label off is recorded as "All labels removed.". See
  [What the feed records](/docs/incidents/notes-owners-and-feed#what-the-feed-records).
- **A maintenance event's or a monitor's "updated" feed entry
  records only what changed, too.** Saving an event's **Maintenance
  Details** or **Affected Resources** card or a monitor's details with
  nothing changed, or an API client, a workflow, Terraform or a script
  writing an event or a monitor back as it is, used to add an entry
  repeating the title (a monitor's name), window, description, reminders,
  status pages, affected resources and labels it carried - posted to its
  Slack and Microsoft Teams channels too - and every write that carried an
  event's labels or its **Send reminders** switch started its reminder
  interval over. Now each line is written for a value that changed, and
  nothing for a save that changed nothing; an event's reminder rule is
  matched again only when its labels change or **Send reminders** is
  flipped. A time counts as the same when it names the same moment,
  however it is written, and the reminders, status pages, affected
  resources and labels as the same set in any order. Clearing an event's
  description, reminders, status pages or labels, or a monitor's
  description or labels, is recorded now, and a monitor's name,
  description and label names show as typed instead of being read as
  Markdown. An event moved from **Scheduled** straight into a state of
  your own placed between **Ongoing** and **Ended** now starts the way
  **Ongoing** does: its monitors change to its **Change Monitor Status
  to**, where until now they were left as they were. See
  [Maintenance events](/docs/status-pages/subscribers#maintenance-events).
- **A maintenance event in a state of your own before Ongoing starts at
  its time, and is listed as coming up.** A maintenance event
  moved on from **Scheduled** to a state of your own placed above
  **Ongoing** - a "Confirmed" step, say - was never started at its
  **Starts At**: its monitors were not put into maintenance and its
  owners and subscribers were not told, until someone moved it on by
  hand. It also dropped off its status pages' upcoming events and their
  RSS and Atom feeds, off the Microsoft Teams app's scheduled maintenance,
  and its subscribers' reminders before the event were dropped. It now
  starts at its time the way an event left in **Scheduled** does, and
  until then it is listed and reminded about as one to come. An event
  already past its start in such a state is started within a minute of
  the upgrade - and ended a minute later when its **Ends At** has passed
  too - with its owners and subscribers told as for any start and end, so
  before upgrading, move on or delete any such event that was left
  behind. A state of your own placed before **Scheduled** - a draft or an
  approval step - is left to a person, as before. Four smaller changes come with
  it. Every change of an event's state works out the status of the
  network sites it covers at once, also when it moves back because the
  entry of the state it is in was deleted from its **State Timeline**,
  where until now a move back waited for the five-minute sweep. An event
  is complete in **Completed** and in every state of your own placed after
  it - "Archived": its owners' reminders are no longer planned again for
  it after a reminder rule change, Microsoft Teams treats it as closed
  when it looks for reactions to turn into notes, and its feed and status
  page timeline mark it as done. The event's **Measurements** card
  treats an event in a state of your own placed after **Ended** as over,
  as its header does, and "the ended state entered" and "the completed
  state entered" are the moves into a state where the event is over or
  complete, so an event completed straight from **Ongoing** records its
  end there. And a state carrying more than one of the four built-in flags
  now reads the same on the event's header as on the server. Projects
  with no states of their own see only the network site and measurement
  changes. See
  [Maintenance events](/docs/status-pages/subscribers#maintenance-events).
- **A maintenance event in a state of your own after Ongoing counts as
  in progress everywhere.** A maintenance event moved on from
  **Ongoing** to a state of your own placed above **Ended** - a
  "Verifying" step, say - kept its monitors in maintenance, but nothing
  else took it for in progress: its status pages' overview left it out
  altogether, the network sites and telemetry series it covers were no
  longer silenced, SLO burn-rate alerts on its monitors fired, the
  **Ongoing** lists under **Scheduled Maintenance** and **Home**, their
  menu badges and the **Ongoing maintenance** tile left it out, the
  Microsoft Teams app did not list it, and nothing ended it at its **Ends
  At**: it stayed in that state, with its monitors in maintenance, until
  someone moved it on. Every one of them now asks one rule: an event is
  in progress in the ongoing state and in every state of your own placed
  between **Ongoing** and **Ended**. Such an event is ended at its **Ends
  At** like an ongoing one, telling its subscribers if **When the event
  ends** is on, so an event left in "Verifying" past its end is ended
  within a minute of the upgrade. A state of your own placed after
  **Ended** - "Reviewing" - is over: moving an event into it from
  **Ongoing** or "Verifying" now ends it the way **Ended** does, where
  until now its monitors stayed in maintenance for good, and the event's
  header no longer offers **Mark as Ended** for it. A state placed before
  **Ongoing** still waits for the start. Moving an event by hand into a
  state of your own that starts or ends it starts **Notify Status Page
  Subscribers** the way **Mark as Ongoing** or **Mark as Ended** would.
  The status page's scheduled events page and its RSS and Atom feeds also
  list an event in progress that started before the page's history
  window. Projects whose own states all sit before **Ongoing** see no
  change. Three smaller fixes come with it: moving an event's **Starts
  At** moves its first reminder with it when its reminder rule waits for
  the start; taking off its last affected resource besides the monitors
  is recorded in its feed as "No other affected resources."; and a
  **Starts At** or **Ends At** written without a time zone is compared as
  UTC, as it is stored, so a server not running in UTC no longer records a
  move that was not one. See
  [Maintenance events](/docs/status-pages/subscribers#maintenance-events).
- **Saving a secret back as it is changes nothing.** A monitor secret, a
  workflow variable, a runbook secret or credential, an LLM provider's
  API key, an OIDC client secret and the other values OneUptime stores
  encrypted are encrypted afresh on every save, so a save that sent one
  back unchanged looked like a change: it ran the record's **On Update**
  workflows, pushed the record to open dashboards and added an audit log
  entry. A value written back as it is now counts as unchanged; a new
  value still does all three, and is still stored encrypted.
- **On OneUptime Cloud, API keys stop working below their plan, and SCIM
  only removes people.** A project's API keys need **Growth** and its SCIM
  connections - the project's and its status pages' - need **Scale**.
  Until now they kept working after a trial ended or the project moved to a
  lower plan. Now every request made with one of the project's API keys -
  the REST API, Terraform, the CLI, MCP clients connected with an API key -
  is refused with `402` and a message that names the plan, and every SCIM
  request that would add or change people or groups is refused with `402`
  in the SCIM error format. SCIM still deactivates, deletes and removes
  people on every plan, so anyone who leaves still loses their access.
  Nothing is deleted: they work fully again as they are as soon as the
  project is back on the plan, within a minute. Project Owners get
  an email when a plan change stops them, and the
  owners of projects that were already below these plans get one email
  after this upgrade saying what stopped and how to turn it back on.
  **Project Settings** > **Billing and Invoices** > **Billing** names how many a lower plan stops or
  limits. People signing in, MCP clients connected by signing in, telemetry
  ingestion keys, probe keys and agent keys are not affected, and
  self-hosted installs (no plans) see no change. See
  [API keys and SCIM below their plan](/docs/api-reference/api-reference#api-keys-and-scim-below-their-plan).
- **A switch written as text is the switch that is stored, and a save that
  changes nothing starts nothing.** The API, Terraform and workflows may
  send an on/off field as text or a number: `"true"`, `"yes"`, `"on"`,
  `"1"` or `1` for on, `"false"`, `"no"`, `"off"`, `"0"` or `0` for off. The
  database always stored those as on or off, but OneUptime itself read the
  text: a maintenance event sent with
  `"isVisibleOnStatusPage": "true"` showed on its status page with its
  images left private, so they did not load there, and a monitor sent with
  `"isArchived": "false"` stayed unarchived but was stamped with who
  archived it, and when. Now
  every such value is the on or off the database stores, everywhere
  OneUptime reads it. A value the database cannot store, such as `"maybe"`,
  `""` or `2`, is refused with `400` and a message naming the field
  (`isEnabled must be true or false.`) instead of a server error; that
  includes `""` for an SLO burn-rate rule's alert and incident options,
  which used to be read as their default. Writing a record back with the
  values it already has - a switch that is off sent as off, a count of 0
  as 0, the same labels in another order - no longer starts its **On
  Update** workflows, sends a live update or adds an audit log entry, and
  an entry for a real change lists only the fields that changed. A
  workflow's **Fields to watch** now hears only the fields an update changes, and
  hears every change to them: one listening on a switch also runs when the
  switch is turned off, which it used to miss. See
  [Switches](/docs/api-reference/api-reference#switches).
- **Runners moved from Project Settings into Runbooks.** Runners are now under
  **Runbooks → Runners** (`…/runbooks/runners`) and Runner Credentials under
  **Runbooks → Runners → Credentials** (`…/runbooks/runner-credentials`), next
  to the runbooks whose steps they run. The old `…/settings/runners` and
  `…/settings/runner-credentials` URLs redirect, so bookmarks keep working.
  Nothing else changes: Runners keep their ids, keys, capabilities and
  permissions, and they still run AI code fixes and AI remediation commands.
  A Runner image older than this release still prints "Project Settings >
  Runners" in its log messages; read that as Runbooks → Runners.
- **Live updates end with the sign-in that opened them, and ask what every
  request asks.** An open page's live updates - the counters in the header,
  live logs, the AI chat - now stop when its sign-in does: signing out,
  changing the password, being blocked, or the 15-minute access token
  running out. A minute before the token runs out the page renews its
  sign-in and reconnects on its own, so its live updates carry on; a
  sign-in that cannot be renewed takes the person to the sign-in page, as
  before. A project that requires SSO, or an instance that does, gives live
  updates only to pages signed in with SSO, and sends a page without one
  to sign in with SSO, as its requests already did - including pages
  already open when the requirement is turned on. A change to someone's
  permissions, a block, or no longer being a master admin reaches their
  open pages at once, on every app server rather than only the one that
  made the change: each app server keeps one more connection to Valkey,
  subscribed to the `oneuptime:realtime:access-changes` channel. When that
  channel cannot be reached, a server catches up within 30 seconds for
  permissions, a minute for a block, and the access token's 15 minutes for
  a session or a newly required SSO sign-in. See
  [Users, Teams & Permissions](/docs/permissions/index).
- **Turning a project's SSO provider off, or deleting it, ends the sign-ins
  it gave.** Where SSO is required, people who signed in with a SAML or
  OIDC provider that is turned off or deleted have to sign in with SSO
  again at their next request, their open pages stop receiving live
  updates, and MCP clients they connected with that sign-in have to be
  connected again. Turning the provider on again does not bring those
  sign-ins back, and a provider that is already off when you upgrade counts
  as turned off at the upgrade. A new certificate or client secret keeps
  everyone signed in. While a project requires SSO, its last provider, and
  the provider it requires, cannot be turned off or deleted until Require
  SSO to Sign In is turned off; when the whole server requires SSO, a
  project's last provider cannot be turned off or deleted until another one
  is on. See
  [SSO](/docs/identity/sso#turning-a-provider-off-or-deleting-it).
- **Global and status page SSO providers end their sign-ins the same way,
  and turning on Require SSO to Sign In needs a provider.** Turning a
  global SAML or OIDC provider off, or deleting it, ends the sign-ins it
  gave, as a project's provider does, and turning it on again does not
  bring them back; a global provider already off when you upgrade counts as
  turned off at the upgrade. A change to a global provider or to its
  attached projects that would leave a project that requires SSO - itself
  or because the whole server does - with no provider to sign in with is
  refused, naming the projects. Turning on Require SSO to Sign In, for a
  project or for the whole server, is refused while no provider would sign
  people in there; the message says what to set up first. Turning a status
  page's SSO or OIDC provider off, or deleting it, signs out the private
  users it signed in, and a status page that requires SSO no longer keeps
  sessions that signed in with a password. Private users whom only SSO
  ever signed in sign in once more after the upgrade. See
  [Global SSO](/docs/identity/global-sso#turning-a-provider-off-or-deleting-it)
  and [Status Pages](/docs/status-pages/index#sso-and-oidc).
- **Creating a project follows the SSO rules too, and changes that let
  people sign in reach every app server at once.** While the whole server
  requires SSO to sign in, creating a project needs a global SSO provider
  that is on and signs people in to every project, since a new project has
  no provider of its own yet; without one, creating a project is refused,
  and the message asks a server admin to turn one on. Master admins can
  still create projects. A project created with Require SSO to Sign In
  already on needs the same. Turning a provider or a global provider's
  attachment on, lifting a global provider's restriction to its attached
  projects, and turning Require SSO to Sign In off, for a project or for the
  whole server, now reach every app server at once, as changes that end
  sign-ins already did, rather than when another server's cached answer
  runs out a minute later. Only when two changes to the same setting are
  saved at the very same moment can an app server still take up to a
  minute to follow. See
  [SSO](/docs/identity/sso#requiring-sso-for-your-project) and
  [Global SSO](/docs/identity/global-sso#enforcing-sso).
- **Saving Require SSO to Sign In on again is checked as turning it on is.**
  A save that sends Require SSO to Sign In on - for a project or for the
  whole server - or names the provider a project requires is now checked
  even when the setting has that value already, as the API, Terraform and
  other tools that send every setting with each save do. While no provider
  would sign people in there, or the provider a project requires is off,
  such a save is refused with the message turning it on gives, whatever
  else it changes: turn a provider on, or turn the setting off, first.
  Turning it off and clearing the required provider are never refused. See
  [SSO](/docs/identity/sso#requiring-sso-for-your-project).
- **The sign-in page offers an emailed sign-in link, even with no working mail
  server.** After the upgrade, a self-hosted server's sign-in page shows
  **Email me a sign-in link**, so people can sign in with an emailed link
  instead of their password. A server with no working mail server still offers
  it, and the email never arrives. To take it off the page, turn off
  **Let people sign in with an emailed link** on
  **Admin Dashboard > Settings > Authentication**. See
  [Sign in with an emailed link](/docs/introduction/your-account#sign-in-with-an-emailed-link).
- **A record you may not read can no longer be changed or deleted, and a
  change by ID that reaches nothing says so.** A change or a delete - from
  the dashboard, the API, Terraform, the MCP tools or a workflow - now
  reaches only the records its caller may read, and a record read through
  another one only through a record its caller may read. The roles
  OneUptime ships work as before: each one that may change or delete a kind
  of record may read it, alert roles still see which incidents their alerts
  are linked to, the Telemetry roles still read metric pipeline rules and
  source maps, and everyone still reads the log of the notifications sent
  to them. What changes is for custom roles and API keys built from single
  permissions:
  - A permission to change or delete a kind of record needs one to read it:
    `EditProjectIncident` without a permission to read incidents changes no
    incident. A role whose reads are limited to some labels or owners
    changes and deletes only those records, however wide its edit or delete
    permissions are, and a block on reading takes changing and deleting
    away too.
  - A record read through another one - an incident's or alert's notes, a
    status page's announcements and domains, an on-call policy's escalation
    rules and the like - needs a permission to read that other record:
    `ReadIncidentInternalNote` without one to read incidents now reaches no
    note, where it reached the notes of every incident. A block with labels
    on reading incidents leaves out the notes of the incidents carrying
    them.
  - Changing or deleting one record by its ID (`PUT` or
    `DELETE /api/<resource>/<id>`, and the `update-item` and `delete-item`
    routes) answers `404` when the record does not exist or the caller may
    not read it, and `422` when the caller may read it but not change it.
    A delete used to answer `200` with nothing deleted, and an update `422`
    in both cases. Terraform reads a `404` on destroy as already gone.

  Give a custom role or an API key the read permission beside each edit or
  delete permission, and the parent's read permission beside a note's or an
  announcement's. A Project Admin API key now also reads the project's SSO
  and OIDC providers it could already change. See
  [Changing or deleting a record you may not read](/docs/api-reference/api-reference#changing-or-deleting-a-record-you-may-not-read)
  and [Users, Teams & Permissions](/docs/permissions/index).
- **A record read through another one is created only under a record its
  creator may read.** The notes, state timeline and feed of an incident,
  an alert, an episode or a maintenance event, a status page's
  announcements, domains, groups and owners, an on-call policy's
  escalation rules and the other records read through another one are
  created - from the dashboard, the API, Terraform or the MCP tools - only
  under one the caller may read, by the rule a read of it follows: the
  labels or owners the caller's permission to read it reaches, less what a
  block with labels on reading it takes away. One the caller may not read
  is refused as if it did not exist, with the `400` that names the field
  and the ID, and nothing is written. A private incident, alert or episode
  takes them only from its owners, directly or through a team, and from
  Project Owners and Project Admins. An announcement is created only on status
  pages the caller may read, each of them, and a caller whose
  permission to read status pages reaches only some of them names at least
  one. The roles OneUptime ships work as before, and so does a custom role
  or an API key that reads the records it creates under across the
  project. What changes is for the ones built from single permissions:
  `CreateIncidentInternalNote` without a permission to read incidents now
  creates no note, where it could add one to any incident, and with
  `ReadProjectIncident` limited to some labels or to **Owned** scope it
  adds notes to those incidents only. A monitor's status history follows
  the same rule: an incident someone declares or edits changes the status
  of the monitors they may read and leaves the others as they are. Give a
  custom role or an API key the read permission of the record it creates
  under beside each such create permission. See
  [Records a request names](/docs/api-reference/api-reference#records-a-request-names)
  and [Users, Teams & Permissions](/docs/permissions/index).
- **A record moved under another one, or given more records in a list,
  gets only records its editor may read, and a create permission restricted
  to labels or to Owned scope holds the record it creates.** A change that
  moves a record read through another one - an announcement put on more
  status pages, a rule moved to another service - follows the rule a create
  follows: each record it adds as a parent must be one the caller may read,
  or the change is refused with the `400` that names the field and the ID,
  and nothing is written. The records a create or a change lists - an
  incident's monitors, an alert's services, a maintenance event's
  status pages - keep to the caller's permission to read that kind of record
  when it has one, and to a block with labels on reading it either way.
  What a change leaves where it is, as a parent or in a list, is not checked
  again. A create permission restricted to labels creates only records
  carrying one of its labels - for a record with no labels of its own,
  records under one that carries one - unless another permission to create
  that kind of record reaches the whole project, and a block with labels on
  a create permission refuses a record carrying one of its labels; either
  is refused with a `422` that names the labels. A create permission scoped
  to **Owned** creates a monitor, a status page or another record with
  owners of its own only for a person, who becomes its owner, and a note
  only on an incident that person or one of their teams owns. Roles and API
  keys whose permissions reach the whole project work as before; give one
  restricted to labels one of those labels on each record it creates. The
  owners picked when creating a monitor, an incident, an alert, a
  maintenance event, a status page or a template, and the first escalation
  rule picked when creating an on-call policy, are added for their creator
  even when the creator's own read does not reach the new record. A pick
  their permission to add it does not reach - restricted to labels the new
  record does not carry, for one - refuses the create, and nothing is
  saved. See
  [Records a request names](/docs/api-reference/api-reference#records-a-request-names)
  and [Users, Teams & Permissions](/docs/permissions/index).
- **The one record a write names, and a change of a record's labels, keep to
  the caller's permissions too.** The one record a create or a change names
  in a field of its own - an alert's monitor, the monitor a status page
  resource shows, a cost budget's service, the incident a runbook run is
  linked to - follows the rule the records a write lists follow, under either
  of its names: one outside the caller's permission to read that kind of
  record, or carrying a label a block on reading it takes away, is refused
  with the `400` that names the field and the ID, and nothing is written. A
  change checks it only when it names another record. OneUptime's global
  probes and AI agents stay open to every project. The records a service
  fills in for its caller - the monitors, status pages and on-call policies
  an incident template adds to an incident declared from it - are checked
  the same way, before anything is saved and before the incident takes its
  number. A change of the labels a record carries keeps it within the
  caller's permission to change it: restricted to labels, the record keeps
  one of them, and a block with labels on changing it refuses giving it one
  of its labels; either is refused with a `422` that names the labels. A
  creator whose permission to create reaches only what they own is made the
  owner right after the save, before anything else happens to the record,
  and when that fails the record is removed again and the create is refused
  with a `500`. The owners of monitors, incidents, alerts,
  maintenance events and their templates are now read through the record
  they own, as a status page's and a service's are. Roles and API keys whose
  permissions reach the whole project work as before; give a custom role or
  an API key restricted to labels the read of the records it names. See
  [Records a request names](/docs/api-reference/api-reference#records-a-request-names)
  and [Users, Teams & Permissions](/docs/permissions/index).
- **What a subscription, a rule's Run Now, an LLM provider list and an AI
  plan's approval reach stays within what they are allowed.**
  - A status page subscription names only resources of its own status page.
    A sign-up or a change on the status page names only the resources the
    page shows, so not one whose monitor is archived, and a create or a
    change by the team, an API key or a workflow names only resources of the
    subscriber's page; any other resource is refused with the `400` that
    names the field and the ID, as one that does not exist is. A change asks
    only about the resources it adds, so a subscription keeps what it names
    already. A subscription saved before this that names another page's
    resource is left as it is: it is told about events only through the
    resources of its own page, as it always was.
  - **Run Now** on a network's site assignment, device label and auto import
    rules takes permissions that reach the whole project, as every other
    rule's **Run Now** does: editing the rule, and `EditNetworkDevice` - or,
    for an auto import rule, `CreateNetworkDevice`, and `CreateProjectMonitor`
    when the rule has a Monitor Template. A permission restricted to labels
    or to owned resources is refused with a `422`, and so is a team's block
    with labels on the resources a run changes, for every rule's **Run Now**:
    the run would change the resources carrying those labels too. Give a
    role or an API key that runs rules these permissions scoped to all
    resources in the project.
  - LLM providers are read only by the project's members who may read its
    settings (`ProjectOwner`, `ProjectAdmin`, `ProjectMember`, `Viewer`,
    `SettingsAdmin`, `SettingsMember`, `SettingsViewer` and `ReadProjectLlm`);
    a request that is not signed in gets a `401`. The list of global LLM
    providers on **Project Settings → AI → LLM Providers** shows their name,
    description and price to anyone signed in.
  - Approving an AI command plan with an SSH command needs permission to
    read runbook credentials (`ReadRunbookCredential`, or `ProjectOwner` or
    `ProjectAdmin`), as naming a credential in a runbook step does; without
    it the approval is refused with a `422` and nothing runs. Saving an auto
    remediation rule that lets OneUptime AI run its commands without asking -
    OneUptime AI composing commands, **Fix without asking** and a command
    allowlist - needs the same permission when the save turns that on
    (switching such a rule on included) or adds allowlist patterns or
    Runners. Rules that already run that way keep running, and narrowing
    them or turning that off needs nothing more. Turning on **Runs AI
    Remediation Commands** for a Runner that holds SSH credentials needs the
    same permission; a Runner that runs them already keeps doing so.
    `ProjectMember` and the runbook roles approve such plans once
    `ReadRunbookCredential` is added to their team.
  See [Letting subscribers choose resources and event types](/docs/status-pages/subscribers#letting-subscribers-choose-resources-and-event-types),
  [Run Rules on Existing Resources](/docs/configuration/run-rules-now#before-you-begin)
  and [Users, Teams & Permissions](/docs/permissions/index).
- **Who owns a resource, and a setting that holds credentials, are named
  only by someone who may read them.** The owners of every resource - on-call
  policies and schedules, monitor groups, dashboards, incoming call
  policies, workflows, runbooks, probes, hosts and clusters, SLOs and the
  rest - are now listed, read, added and removed through the resource they
  own, as a monitor's, a status page's and a service's are: a role or an API
  key restricted to labels reaches the owners of the resources carrying its
  labels, a block with labels on reading the resource leaves out their
  owners, and a permission on owners alone reaches none. The owners of
  incoming call policies now take the policy's own roles (`SettingsAdmin`,
  `SettingsMember`, `SettingsViewer`) instead of the on-call ones. A create or
  a change that names an SMTP server, a call and SMS provider, a runbook
  credential, SNMP credentials, a video call connection or an API key - a
  status page's SMTP server or call and SMS provider, an incoming call
  policy's provider, the credential a Kubernetes cluster gives OneUptime AI,
  a network device's or site's SNMP credentials, a video call's connection,
  an API key permission's key, the credential of a runbook's SSH and
  Kubernetes steps - needs a permission to read that kind of setting, and
  is otherwise refused with the `400` that names the field and the ID; a
  change that keeps the setting a record names already is not asked about.
  A role that edits status pages but cannot read the project's SMTP servers
  or call and SMS providers, such as `StatusPageAdmin`, no longer picks one
  for a status page; a runbook author needs `ReadRunbookCredential` to name a
  credential in a step. Searching for numbers to buy, and listing the numbers
  a call and SMS provider owns, take the same read of the provider they
  name. Where a project was bought - its reseller, its reseller plan and its
  license - is set by OneUptime alone: a create of a project that sends
  `resellerId`, `resellerPlanId`, `resellerLicenseId` or their relations is
  refused with a `400` that names the field, as a change of them already was.
  See
  [Records a request names](/docs/api-reference/api-reference#records-a-request-names)
  and [Users, Teams & Permissions](/docs/permissions/index).
- **Adding and removing owners keeps to the `Owned` scope.** A permission to
  add and remove a resource's owners - such as `MonitorAdmin`,
  `MonitorMember` or `ProjectMember`, given to a team directly or through a
  custom role - that is scoped to `Owned` now adds and removes them only on
  the resources its people or their teams own, however many more they may
  read. It used to reach the owners of every resource they could read.
  Owners are still read through the resource, and permissions over the
  whole project, API keys and workflow steps add and remove any owner. Give
  someone who manages the owners of resources they do not own that
  permission over the whole project, or restricted to labels. See
  [Users, Teams & Permissions](/docs/permissions/index).
- **The `Owned` scope narrows every resource with owners.** Monitor groups,
  on-call schedules, alert and incident episodes, incoming call policies,
  incident and maintenance templates, probes, Runners and AI agents have
  owners too, and a permission scoped to `Owned` - such as `MonitorAdmin`,
  `OnCallMember` or `ProjectMember` - now changes and deletes only the ones
  its people or their teams own, and adds and removes owners only on those.
  What belongs to one goes with it: a schedule's layers, the people in them
  and its shared calendar link, an incoming call policy's escalation rules, an
  episode's notes, state changes and role members, and the monitors in a
  monitor group. Incidents and alerts are added to an episode, one or many at
  a time, only where the person or their team owns them. Monitor groups,
  episodes and incoming call policies are also read only where owned; probes,
  Runners, AI agents, on-call schedules and templates are still read in full,
  so they can be picked - all but a Runner's key, which shows only where
  owned. Someone who creates one of them with a permission scoped to
  `Owned` is made its owner; one that nobody owns is changed only by a
  permission over the whole project, so make your teams the owners of the ones
  they look after - an episode a grouping rule opens takes the rule's episode
  owners. See
  [Users, Teams & Permissions](/docs/permissions/index).
- **Every grant and scope narrows what it reaches, and a read by ID of a
  record you may not read answers `404`.** The same rule now holds in the
  places it did not yet reach:
  - Reading one record by its ID (`POST /api/<resource>/<id>/get-item`)
    answers `404` when the record does not exist, is in another project or
    is one the caller may not read - the same answer for each, as a change
    or a delete by ID already gives. It used to answer `200` with an empty
    body. The dashboard shows such a record as not found, as before. The
    MCP tools answer with a not-found error that points to the list tool,
    and the CLI exits with code `3`. The Terraform provider removes a
    resource it can no longer read from its state when it refreshes, and
    the next plan creates it again: give the API key Terraform uses the
    permissions, and the labels, to read every resource it manages (see
    [Troubleshooting](/docs/terraform/troubleshooting#a-resource-leaves-the-state-and-the-next-apply-creates-it-again)).
  - An **All Operational Resources** permission restricted to labels
    (`ReadAllOperationalResources`, `EditAllOperationalResources`,
    `DeleteAllOperationalResources`) reached every monitor, incident,
    status page and other operational resource of the project, whatever
    its labels. It now reaches the ones carrying one of its labels, as each
    resource's own permission restricted to the same labels does, and a
    block with labels on it takes the resources carrying those labels away
    from what it grants. A team or an API key that needs every resource
    holds the permission at **All** scope.
  - When a role may read incidents only at **Owned** scope, the records
    read through an incident - its notes, state timeline, feed and the
    like - are those of the incidents its people or their teams own, for
    reading, changing and deleting alike, whatever the scope of the
    permission for the records themselves. The same holds for alerts,
    episodes, scheduled maintenance, monitors, on-call policies, status
    pages and every other record that others are read through: an episode's
    notes, or a status page's announcements, used to reach those of every
    episode or status page.
  - Deleting telemetry - logs, traces, metrics, exceptions, profiles and
    session replays - keeps to the resources whose telemetry the caller may
    both read and delete, less the ones a block with labels takes away,
    and is made in one project at a time: a request across all of the
    caller's projects is refused. A delete of one row by its ID that
    reaches nothing answers `404`, or `422` when the caller may read the
    row but not delete it.
  - A status page's SAML and OIDC sign-in providers are read by
    `ProjectOwner`, `ProjectAdmin`, `ProjectMember`, `Viewer` and the
    **Read Status Page SSO** and **Read Status Page OIDC** permissions,
    and no longer by every member who may read the status page. The status
    page's own sign-in page is not affected.

  See [Reading one record by its ID](/docs/api-reference/api-reference#reading-one-record-by-its-id)
  and [Users, Teams & Permissions](/docs/permissions/index).
- **Runbook Member runs runbooks and builds none.** `RunbookMember` could
  create and delete runbooks, Runners and their owners, though not edit
  them. It now opens runbooks and their runs and runs them - starts a run,
  completes or skips its steps, cancels it - and creates, changes and
  deletes none of them: give `RunbookAdmin` to the people who build
  runbooks. A role also runs only the runbooks its labels and owned scope
  reach, read with that role's own grant: before, a `RunbookMember` limited
  to some labels could run every runbook in the project, from the
  runbook's page, its API or by approving a remediation suggestion.
  **Run Now** is locked, with the reason in its tooltip, for whoever cannot
  run runbooks. `WorkflowMember` no longer adds or removes a workflow's
  owners. See [Permissions](/docs/runbooks/configuration#permissions).
- **The billing roles do what they say.** `BillingViewer` reads the
  project's billing pages and records - the plan and subscription,
  invoices, usage, balances, AI credits, payment methods and the billing
  contact details - and changes nothing. `BillingMember` also downloads
  invoices and changes the billing contact details, and `BillingAdmin`
  does what `BillingMember` does and switches SMS, phone calls, WhatsApp
  and Telegram. Before, a team or an API key with only `BillingViewer` or
  `BillingMember` could read none of it, and the billing page failed for
  everyone but owners. **Manage Billing** now reads and pays invoices too.
  Changing the plan, payment methods or balances, and paying invoices,
  still takes `ProjectOwner` or **Manage Billing**: those buttons are
  locked for everyone else, saying who may.
- **The owners' emails follow team blocks.** The emails Project Owners
  get - plan changes, the plan cut-off, AI limits and credits, low
  balances - go to the members who hold `ProjectOwner`, and no longer to
  someone a team blocks from it. A pending invitation is not membership.
- **Every role's description says what the role does.** The role picker's
  descriptions were checked against each role's permissions. The ones
  that promised more than the role does - `SettingsAdmin`'s API keys,
  teams, labels, SSO and domains, `TelemetryAdmin`'s pipelines and
  ingestion keys, `MonitorAdmin`'s probes and secrets, `StatusPageAdmin`'s
  SSO - now say what it does, and the ones that said too little, such as
  `ProjectMember`'s "can view most resources", say what it changes. No
  other role lost anything it could do: only `RunbookMember` and
  `WorkflowMember` above did. **Create Team** is no longer offered to
  `ProjectMember`, `SettingsAdmin` and `SettingsMember`: a team's name
  takes `ProjectAdmin` or **Create Team**, so they could never create one.
- **Connecting Slack, Microsoft Teams or GitHub that does not finish says
  why, on the page it started from.** A connection that failed while
  finishing - a token exchange Slack refused, a read or a write that
  failed - could leave the browser waiting with no answer at all; a
  refused Slack or GitHub connection ended on a bare error page, and the
  Microsoft Teams and GitHub ones could show what Microsoft or GitHub had
  answered. Now the browser always goes back to the page the
  connection started from - Slack or Microsoft Teams in Project Settings
  or in your own User Settings, GitHub on Code Repositories - which says,
  in your language, that it was not connected and why, with its Connect
  button right there. What the provider answered is in the server log
  only. A link that can no longer be used goes to
  `/dashboard/connect-return`, which opens the provider's page in the
  project you have open. Nothing to configure: the redirect URLs of the
  Slack app, the Microsoft app registration and the GitHub App stay the
  same. See [Slack](/docs/self-hosted/slack-integration#troubleshooting),
  [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#connecting-did-not-finish)
  and [GitHub](/docs/self-hosted/github-integration#troubleshooting).
- **A server admin is held to no plan inside a project.** Where billing is
  on, a request a server admin made in a project through the API's own
  routes - a test notification, starting a GitHub connection - was held to
  the project's plan, while creating records never was. One rule now holds
  everywhere: a server admin acting in a project is held to no plan, and
  everyone else to the project's. Installs with billing off, the
  self-hosted default, see no change.
- **Changing a state takes the state timeline's permission, and nothing
  more.** An incident, alert, episode or maintenance event
  changes state, and a monitor changes status, by a new row on its state
  timeline, and the record then takes the new state. That second write
  used to be made with your own permissions, so a custom role with
  **Create Incident State Timeline** but not **Edit Incident** - or a
  team with a block on **Edit Incident** - had its change recorded on the
  timeline and refused on the incident, which kept its old state.
  OneUptime now writes the record's state itself once the timeline row is
  allowed, so those roles change states. If you used a block on editing to
  keep a team from changing states, block the state timeline's create
  permission instead. A note posted with a change still takes the note's
  own permission. A state change that failed after it started also no
  longer holds up the next change to the same record: the next one goes
  ahead at once, where it used to wait about ten seconds and then go ahead
  without the lock that keeps two changes from crossing. See
  [Changing a state](/docs/permissions/index#changing-a-state).
- **Acknowledging alerts as you declare an incident takes what acknowledging
  them takes anywhere else.** Declaring an incident from alerts with the box
  to acknowledge them ticked - `acknowledgeAlertsToLink` in the API - used to
  take **Edit Alert** as well as **Create Alert State Timeline** for each
  alert it acknowledged, more than acknowledging the same alerts one by one
  on their own pages. It now takes **Create Alert State Timeline** alone,
  narrowed by your labels, owners and each alert's privacy as it is on the
  alert's page, so a custom role with that permission but without
  **Edit Alert** - or a team with a block on **Edit Alert** - acknowledges
  the alerts as it declares. A block on **Create Alert State Timeline**
  still keeps a team from it, and the built-in roles see no change. The
  dashboard's box asks for the same, and Terraform does not declare
  incidents from alerts, so nothing changes there. See
  [Acknowledging the alerts as you declare](/docs/incidents/linked-alerts#acknowledging-the-alerts-as-you-declare).
- **An incoming call policy's phone numbers follow the policy's roles.**
  Looking numbers up - `POST /api/notification/phone-number/search` and
  `/list-owned` - needs permission to read incoming call policies and to
  read call and SMS configs, so **Viewer** and the **Settings** roles can
  look numbers up now, and a custom role with **Read Incoming Call Policy**
  alone, which was let in and then told the config was not found, is refused
  with "Looking up phone numbers needs permission to read incoming call
  policies and call and SMS settings." Buying, attaching and releasing a
  number - `/purchase`, `/assign-existing` and `/release` - need permission
  to edit incoming call policies, which **Settings Admin** and **Settings
  Member** have here now, as they do on the policy itself. A team's block
  with no labels on either permission takes it away, where it used to be
  ignored. The dashboard's **Add Phone Number** and **Release** buttons
  stay on screen, locked, for anyone the API would refuse. Buying a number
  still charges your own Twilio account and needs no billing permission.
  Terraform does not manage phone numbers, so nothing changes there. See
  [Who Can Add and Release Phone Numbers](/docs/on-call/incoming-call-policy#who-can-add-and-release-phone-numbers).
- **Slack and Microsoft Teams forms act as the OneUptime member who uses
  them.** Slack's `/incident` and `/maintenance`, Microsoft Teams' `create
  incident` and `create maintenance` cards, and the **Execute On-Call
  Policy** pickers used to list every severity, monitor, monitor status,
  on-call policy and label of the project, and Slack's `/incident` was open
  to anyone in the workspace, connected or not. Now someone whose chat
  account is not connected to OneUptime is asked to connect it, someone who
  may not declare an incident, create an event or execute a policy is told
  so before any form opens, each list holds only what that member may read,
  and the submit is made with the member's own permissions: a record they
  may not read, or one of another project, is refused like one the project
  does not have, and nothing is created. Teams' monitor and on-call policy
  views read as the member as well, and escalating a policy from a card
  needs the permission to execute one. No project setting brings back
  declaring from Slack without a connected account. The REST API and
  Terraform do not change. See
  [Slack](/docs/workspace-connections/slack#creating-incidents-and-maintenance-from-slack)
  and [Microsoft Teams](/docs/workspace-connections/microsoft-teams#creating-incidents-and-maintenance-from-microsoft-teams).
- **Slack and Microsoft Teams buttons act as the OneUptime member who
  presses them.** **Acknowledge**, **Resolve**, **Change State**, **Mark as
  Ongoing**, **Mark as Complete**, **Add Note** and **Execute On-Call
  Policy** on incidents, alerts, episodes and maintenance events,
  and notes saved from a message with a reaction, now make the change the
  dashboard makes for the same action, with the member's own permissions,
  and credit it to them. A member who may not make that change in
  OneUptime, a record outside their labels or of another project, and a
  change the project's plan doesn't include are refused, and nothing
  changes. Microsoft Teams' **Acknowledge** and **Resolve** used to need
  permission to edit the incident or alert; like the dashboard's state
  panel, they now need permission to change its state (**Create Incident
  State Timeline**, **Create Alert State Timeline**), so look over custom
  roles that hold one of the two and not the other. **Change State** lists
  only the states the member may read. Teams' **Escalate** executes its
  policy for the incident, alert or episode its card is about, and a card
  about none of them is answered instead. Executing an archived on-call
  policy, from a record's **Execute On-Call Policy** or through the API
  too, pages no one, and its execution log says why, as declaring an
  incident with one already did. See
  [Slack](/docs/workspace-connections/slack#acting-on-incidents-alerts-and-events-from-slack)
  and [Microsoft Teams](/docs/workspace-connections/microsoft-teams#acting-on-incidents-alerts-and-events-from-microsoft-teams).
- **Ask AI's actions are made as the person who asked.** Acknowledging or
  resolving an incident or an alert, paging an on-call policy, running a
  runbook, changing an incident's severity, starting an AI investigation and
  writing code to a repository from Ask AI now make the change the dashboard
  makes for the same action, with the asking person's own permissions,
  labels and owners, and credit it to them. Acknowledging and resolving used
  to need permission to edit the incident or alert; like the dashboard's
  state panel, they now need permission to change its state (**Create
  Incident State Timeline**, **Create Alert State Timeline**). Paging used to
  need permission to edit incidents and now needs permission to execute
  on-call policies (**Execute On-Call Policies**), and
  running a runbook used to need permission to edit runbooks and now needs
  permission to start runbook executions (**Create Runbook Execution**), so
  look over custom roles that hold the old permission and not the new one.
  A refused action changes nothing, and Ask AI says why. The AI's answers in
  Slack and Microsoft Teams, and autonomous AI investigations, take none of
  these actions. See [Ask AI](/docs/ai/ask-ai#actions-are-made-as-you).
- **An SSH credential reaches a Runner that runs OneUptime AI's commands only
  through someone who may read runbook credentials.** Creating an SSH runbook
  credential with a Runner that has **Runs AI Remediation Commands** on, or
  adding such a Runner to one, now needs permission to read runbook
  credentials (`ReadRunbookCredential`, or `ProjectOwner` or `ProjectAdmin`),
  as turning that switch on for a Runner that holds SSH credentials already
  does; without it the save is refused with a `422` that names the Runner.
  Credentials keep the Runners they were assigned before the upgrade, and
  removing Runners, saving a credential with the Runners it has and
  Kubernetes credentials need nothing more. Creating such a credential and
  turning the switch on by someone without that permission are saved one at
  a time in a project: such a save that waits too long for another, or that
  cannot reach Valkey, is refused with a `400` asking to try again in a
  moment. Saving a Runner without changing its switch - editing its
  description, say - never waits and needs no Valkey, whoever saves it. A
  workflow's steps act as a Project Admin but are never lent the read of
  runbook credentials, or of any other setting that holds credentials: a
  step that would let OneUptime AI's commands use a runbook credential, or
  that names an SMTP server, a call and SMS provider, SNMP credentials, a
  video call connection, an API key or a runbook credential, is refused, and
  its run log says a person who may read them has to make the change.
  Upgrading from 14.0.26 to 14.0.31: those releases asked instead about the
  person who last saved a workflow's steps, recorded in a read-only
  `lastSavedByUserId` column on workflows. That column is dropped on start,
  the API and Terraform no longer return it, and a step is refused whoever
  saved the workflow. See
  [Runbook credentials are removed](#runbook-credentials-are-removed)
  and [What workflow steps can do](/docs/workflows/configuration#what-workflow-steps-can-do).
- **An LLM provider's Additional Parameters are read like its API key,
  and its Base URL is changed only by those who may read them.** A
  provider's **Additional Parameters** are sent to the provider with every
  request and can carry a token or a header, so they are now read only by
  Project Owners and Project Admins (`ProjectOwner`, `ProjectAdmin`), as the **API
  Key** already was. Other members, and API keys holding their roles, get a
  `422` when they ask for `additionalParams`; they can read the new
  read-only `hasAdditionalParams` field instead, which says whether any
  parameters are saved and is worked out from them on every read. Members
  who may edit a provider can still replace its API key and its parameters.
  The API key and the parameters are sent to the provider's **Base URL**,
  so changing `baseUrl` now needs `ProjectOwner` or `ProjectAdmin` as well;
  anyone else gets a `422` that names who may change it. The Terraform
  provider and the MCP server leave out what an API key may not read, so a
  Terraform API key that manages `additional_params` or `base_url` needs
  `ProjectOwner` or `ProjectAdmin`. Everyone who reads a provider reads its
  **Base URL**, so keep keys and tokens out of it. See
  [Who can see a provider](/docs/ai/llm-provider#setting-up-an-llm-provider).
- **Probes and AI agents are read only by members of their project.**
  Reading a project's probes or AI agents takes a role that may read them,
  such as **Viewer**, **Settings Viewer**, **Read Probe** or **Read AI
  Agent** (and the monitor roles, for probes), and a request without a
  signed-in user or an API key is answered with a `401`. Whoever may read,
  create or edit monitors, a monitor's probes, network devices, their
  discovery scans or network sites reads what a probe picker shows of the
  project's probes - name, description, icon, status and whether new
  monitors start with it - but not a probe's key, version, labels or packet
  capture report. A probe's key stays with Project Owners and Project Admins. The
  list of global probes answers signed-in users only.
- **An update or a delete names its project.** A signed-in user's update
  or delete of a project's records that names no project (no `tenantid`
  header), or that asks across all of their projects (the
  `is-multi-tenant-query` header), is refused with a `400` that says to pass
  the project ID. Such a request used to fail with a `500`. API keys act in
  their own project, and the Dashboard and the mobile app always send the
  project with a change, so neither is affected. See
  [Changes are made in one project at a time](/docs/api-reference/api-reference#changes-are-made-in-one-project-at-a-time).
- **A database statement the app stops waiting for is cancelled.** When a
  statement runs past `DATABASE_QUERY_TIMEOUT_MS` (35 seconds by default),
  the app now cancels it on the database and closes the connection it ran
  on, instead of only giving up on it. Behind PgBouncer such a statement
  used to keep running, and a create it was part of could be committed by
  the next request to use that connection, after the first had been told it
  failed. A request whose statement runs that long now waits up to 5
  seconds more, for the database to confirm the cancel, and then fails as
  before. The chart's PgBouncer now refuses a statement that waited 30
  seconds in its queue for a free server connection
  (`pgbouncer.queryWaitTimeoutSeconds`; PgBouncer's own default is 120
  seconds), so it never starts after the app gave up on it. If you run your
  own PgBouncer or a managed pooled endpoint, set its `query_wait_timeout`
  below `DATABASE_QUERY_TIMEOUT_MS`, and keep `statement_timeout` set on the
  app's database role: it still ends a statement whose cancel cannot reach
  the database. A change to SSO sign-in settings, or to the Runners and
  credentials OneUptime AI may use, whose write was cancelled now gives its
  lock back at once instead of holding other such changes for up to a
  minute.
- **A placeholder `ENCRYPTION_SECRET` no longer signs sign-in tokens.** An
  installation whose `ENCRYPTION_SECRET` is unset, `secret`, or the
  `please-change-this-to-random-value` that `config.example.env` sets used to
  sign its sign-in tokens with that public value. It now signs them with a
  random key it generates on its first start and keeps in its database, so
  after the upgrade it asks once more for the sign-ins it cannot renew by
  itself: SSO, and the password of a status page or a dashboard. An
  installation that set its own `ENCRYPTION_SECRET`, as
  [Generate random secrets](/docs/installation/docker-compose#generate-random-secrets)
  shows, sees no change.
- **A workflow's field lists have plain names, and a watched related record
  is heard.** An **On Update** trigger's **Listen on** is now
  **Fields to watch**, and **Select Fields** is **Fields to pass on**. Both
  are picked from a list, and a saved workflow keeps the fields it had. A
  trigger that watched a related record itself, such as
  `{"currentIncidentState": true}`, never ran, because an update changes the
  record's `currentIncidentStateId`: it now runs when that ID changes, so
  check any workflow that has been quietly idle. **Run Workflow** finds a
  record by its number or name as well as its ID, and sends the JSON typed
  for a trigger as JSON: a Manual trigger's **JSON** arrives as an object,
  so a later step reads a field of it without a **Text to JSON** step.
- **Sign-in cookies stay on HTTPS, and an HTTPS installation tells browsers
  to stay there.** OneUptime set its cookies without `Secure`, so a browser
  that signed in over HTTPS still sent its session with any plain-HTTP
  request to the same address. Now every cookie OneUptime sets while the
  browser is on HTTPS is `Secure`, and an installation with
  `HTTP_PROTOCOL=https` sends `Strict-Transport-Security` for its `HOST`: a
  browser that has seen it reaches that name over HTTPS only, on every port,
  for a year (`HSTS_MAX_AGE_SECONDS`, which `config.example.env` now lists;
  `0` makes browsers forget it). Status pages and dashboards on custom
  domains get `Secure` cookies whenever they are served over HTTPS, and no
  `Strict-Transport-Security`. A browser's cookies from before the upgrade
  are replaced as its session renews, or at its next sign-in. With
  `HTTP_PROTOCOL=https`, people have to sign in over HTTPS: a sign-in over
  plain HTTP to `HOST` no longer keeps them signed in. Behind your own proxy,
  check that it sends `X-Forwarded-Proto`, as Caddy and the Nginx example in
  [Set up HTTPS](/docs/installation/docker-compose#set-up-https) do. An
  installation served over plain HTTP (`HTTP_PROTOCOL=http`) sees no change.
- **OneUptime refuses a placeholder `ONEUPTIME_SECRET`.** OneUptime's own
  services prove to each other that a call comes from one of them with
  `ONEUPTIME_SECRET`, and a value the repository ships for it is now refused
  from every caller: unset, `secret`, or a placeholder from
  `config.example.env` (they all contain `please-change-this`). An
  installation that kept one needs no change for its app and workers: they
  call each other with a key derived from the installation's own token
  signing key instead. `npm start` and `npm run update` now give
  `ONEUPTIME_SECRET` a random value in `config.env` when it still holds a
  placeholder. If you start the containers another way, or set
  `oneuptimeSecret` to a placeholder in Helm, and a script of yours calls
  OneUptime with `ONEUPTIME_SECRET`, give it a long random value, as
  [Generate random secrets](/docs/installation/docker-compose#generate-random-secrets)
  shows. An installation that set its own `ONEUPTIME_SECRET` sees no change.
- **OneUptime's own services send `ONEUPTIME_SECRET` in a header, and only to
  the routes that take it.** Those routes read it from the `clusterkey`
  request header alone. A request whose URL carries it is refused. The routes
  that nothing in OneUptime called are removed: the queue statistics and failed
  jobs (`GET .../queue/stats`, `GET .../queue/size`, `GET .../queue/failed`)
  and the pending monitors
  (`GET /monitor/pending-count/...`, `GET /monitor/pending-list/...`). The
  support bundle in the Admin Dashboard shows the queues. A script of yours
  that calls a route with `ONEUPTIME_SECRET` sends it in the `clusterkey`
  header now, and if it ever put it in a URL, change `ONEUPTIME_SECRET` on the
  app and on every service that uses it. An installation's own services need
  no change, during a rolling upgrade too.
- **PostgreSQL answers only on the server itself, and a new install starts
  with a database password of its own.** `docker-compose.yml` published
  PostgreSQL's port 5400 on every address of the server. It is now published
  on `127.0.0.1` only, where `npm run backup` and `restore.sh` reach it as
  before, and the development stack publishes its PostgreSQL, ClickHouse and
  Valkey ports the same way. Anything on another machine that connected to
  port 5400 now needs an SSH tunnel, or a private address published as
  [Back up and restore](/docs/installation/docker-compose#back-up-and-restore)
  shows. On a new install, `npm start` replaces a `DATABASE_PASSWORD` still at
  its `config.example.env` placeholder with a random value
  before PostgreSQL creates its database. An installation whose database
  already exists keeps its password, and `npm start` warns while that is the
  placeholder:
  [Change the database password](/docs/installation/docker-compose#change-the-database-password)
  shows how to change it. If you commented out the port line in
  `docker-compose.yml`, `git pull` stops at that file: run
  `git checkout docker-compose.yml`, then pull again. Helm installs see no
  change.
- **The bundled Runner no longer runs a repository's commands, and holds only
  what it needs.** The Runner that Docker Compose (its `runner` service) and the
  Helm chart (`runner.enabled`) start serves AI code fixes for every project
  without a Runner of its own. It no longer runs a code repository's setup,
  build and test commands, and its code agent has no command tool: the fix is
  written, the pull request opens with its verification shown as skipped, and
  your repository's own CI checks the change. It also starts with only its
  OneUptime URL, its key and its telemetry settings instead of the app's whole
  environment; settings you gave it through `runner.extraEnv` or a Compose
  override stay. To have fixes built and tested before the pull request opens,
  [run a Runner of your own](/docs/ai/ai-agent#run-a-runner-of-your-own): it
  verifies them as before. Runners you installed yourself see no change.
- **Wrong two-factor codes are counted for the account, wherever they come
  from.** Once a sign-in's password is right, every wrong authenticator code
  is counted for that account, from whatever address or network it is
  entered: after five in a row, each next code waits before it is checked,
  one minute at first and twice as long after each wrong code, up to an
  hour. Backup codes have a count of their own, so wrong authenticator codes
  never hold them, and a security key is never held. The account's owner is
  emailed when the waits begin, at most once a day. A sign-in that gets its
  code right, a new password, or a master admin's reset of two-factor
  authentication ends the wait, and wrong codes are forgotten a day after
  the last one. Someone who gets their code right within five tries sees no
  change. See [Your Account](/docs/introduction/your-account).
- **A global probe and the bundled Runner no longer authenticate with a key
  the repository ships.** A global probe runs the monitors of every project on
  the installation, and the bundled Runner serves AI code fixes for every
  project, so the keys they present must be the installation's own, never a
  value that is public in the OneUptime repository. `REGISTER_PROBE_KEY` (which
  registers a global probe), a global probe's own key (`GLOBAL_PROBE_1_KEY`,
  `GLOBAL_PROBE_2_KEY`) and the Runner's `ONEUPTIME_RUNNER_KEY` are now refused
  when unset, `secret`, or a placeholder from `config.example.env` (they all
  contain `please-change-this`). `npm start` and `npm run update` give each of
  these a random value in `config.env` when it still holds a placeholder, and
  the bundled probe re-registers under its new key without losing its monitors.
  The Helm chart already generates random values for all of them. If you start
  the containers another way, or run a global probe or the in-cluster Runner
  with one of these keys set to a placeholder, set it to a long random value,
  as [Generate random secrets](/docs/installation/docker-compose#generate-random-secrets)
  shows: until then that probe or Runner cannot register. Custom probes and
  Runners you installed yourself, which already have their own keys, and an
  installation that set its own keys, see no change.
- **Probes, Runners, the infrastructure agent and OneUptime's own services
  follow redirects only on the server they call.** A request that carries one
  of their keys follows a redirect to the same address, or to that address
  moved from `http` to `https`, and nowhere else: a redirect to another server
  fails the request, with an error that names that server. If your OneUptime
  address redirects to another host name, such as an old domain to a new one,
  set `ONEUPTIME_URL` on your probes and Runners, and the infrastructure
  agent's `--oneuptime-url`, to the address it redirects to. An address that
  answers directly, or only moves from `http` to `https`, sees no change.
- **The bundled ClickHouse and Valkey get passwords of their own.** When
  `CLICKHOUSE_PASSWORD` or `VALKEY_PASSWORD` in `config.env` is still the
  `config.example.env` placeholder, `npm start` and `npm run update` now give
  it a random value, on an existing install too. That is done only while
  `CLICKHOUSE_HOST` or `VALKEY_HOST` names the ClickHouse or Valkey that Docker
  Compose runs: both take their password each time they start, so the same
  start recreates them with the new one, and ClickHouse keeps its data. A tool
  of your own that signs in to either needs the new value from `config.env`. A
  placeholder for a ClickHouse or cache you run elsewhere is left as it is, and
  `npm start` says so. At startup, the app now also warns when
  `REGISTER_PROBE_KEY` is unset or a value the repository ships, or a datastore
  password is one. A probe's, a Runner's or an AI agent's key can no longer be
  set to such a value, and a Runner of yours that has one stops connecting
  until you reset its key in the dashboard and give the Runner the new one.
  With Helm and the Altinity operator (`clickhouseOperator.altinity.enabled`),
  a new install gives the operator's own ClickHouse user a random password
  instead of the one its chart ships to every installation. An existing install
  keeps its password, and `helm upgrade` says how to change it.
- **Incoming email needs a webhook secret of your own.** Once
  `INBOUND_EMAIL_DOMAIN` is set, OneUptime takes an email from SendGrid only
  when the webhook URL ends with `INBOUND_EMAIL_WEBHOOK_SECRET`. While that is
  empty, or a placeholder from the setup guide, every email is refused with
  `503` and none reaches an Incoming Email Monitor or a workflow; the app says
  so at startup, and so does `helm upgrade`. If the Destination URL in
  SendGrid's Inbound Parse settings already ends with a long random value of
  your own, set `INBOUND_EMAIL_WEBHOOK_SECRET` to that value; otherwise first
  make that URL end with a new one, then set the secret to the same value, as
  [Configure OneUptime](/docs/self-hosted/sendgrid-inbound-email#configure-oneuptime)
  shows. With Docker Compose, set it in `config.env` and run `npm start`; with
  Helm, set `inboundEmail.webhookSecret` and run `helm upgrade`. SendGrid
  retries a refused email for up to three days, so the emails sent meanwhile
  arrive once it is set. An installation that set its own secret sees no
  change.
- **The bundled Runner registers with its own key, and holds no
  `ONEUPTIME_SECRET`.** The Runner that Docker Compose (its `runner` service)
  and the Helm chart (`runner.enabled`) start now registers with its
  `ONEUPTIME_RUNNER_KEY`, which the app is given too, so its container no longer
  holds `ONEUPTIME_SECRET`, the key OneUptime's own services call each other
  with. `npm run update` and `helm upgrade` set this up. If you start the
  containers another way, give the app the Runner's `ONEUPTIME_RUNNER_KEY`, set
  `ONEUPTIME_RUNNER_SHARED` to `true` on the Runner, and take `ONEUPTIME_SECRET`
  out of its environment. A Runner of an earlier release, or one that is still
  given `ONEUPTIME_SECRET`, keeps registering with it, and the app logs that it
  should be updated.
- **Global Runners take OneUptime AI's code fixes, and the shared Runner is
  gone.** The bundled global Runner, and every global Runner a master admin
  adds, now works in every code repository on **Global Runner**: one that
  picks it in its Runner setting in Code, or that picks no Runner in a project
  with no default Runner, while the project uses global Runners. Projects that
  turn global Runners off, and repositories that pick their own Runner, see no
  change. On a global Runner, a fix never runs
  the repository's own setup, build and test commands, and the code agent has
  no command tool: the fix is written and opened for review with its
  verification shown as skipped, as on the shared Runner before. A Runner of
  your own still builds and tests fixes: see
  [Run a Runner of your own](/docs/ai/ai-agent#run-a-runner-of-your-own). A
  global Runner reaches Git servers on the internet only, over HTTPS, except on
  a self-hosted OneUptime, where it may reach the private Git servers the
  server itself may reach. It still never runs Bash, SSH or kubectl steps,
  OneUptime AI's commands, or a step that needs a credential. A global Runner
  acts only for the fix it took: it is handed that fix's details, and its
  repository's token, only while it works on it. On every Runner, the token a
  fix is handed for a GitHub repository now reaches that one repository, not
  every repository the GitHub App can reach, and the Runner revokes it when the
  fix ends. The separate shared Runner, which the notes above call the bundled
  Runner, is gone. Docker
  Compose no longer has the `runner` service and no longer uses
  `ONEUPTIME_RUNNER_KEY`, `ONEUPTIME_RUNNER_PORT` or
  `ONEUPTIME_RUNNER_ONEUPTIME_URL`: `npm run update` removes the old container
  (`docker compose up -d --remove-orphans` does, if you run Compose by hand),
  and you may delete those three lines from `config.env`. The Helm chart no
  longer has the `runner` deployment and ignores `runner.*` values, which its
  schema still accepts so old values files keep working: remove `runner:` from
  your values, and move `runner.keda` to `globalRunner.keda`, which has the same
  fields. A Runner still started as the shared Runner, with
  `ONEUPTIME_RUNNER_SHARED` set to `true`, now logs that the shared Runner is
  gone and stops: remove it from your deployment. If you set
  `GLOBAL_RUNNER_REPLICAS=0` or `globalRunner.enabled: false`,
  that now also stops AI code fixes in the repositories on **Global Runner**:
  turn the global Runner back on, or pick a Runner of your own for those
  repositories in Code. The Admin Dashboard's Global AI Agents page, under
  **Settings → AI**, is removed: for global Runners, open **Settings**, then
  **Global Runners**. A Runner you started with the ID and key of a global AI
  agent from that page no longer takes work, and says so: start it with a
  global Runner's ID and key instead. AI agents a project created before 12.0
  keep working as before. See
  [Global Runners](/docs/runbooks/agents#global-runners).
- **Wrong probe and Runner keys are counted.** One address may send only ten
  different wrong keys for one probe, Runner or AI agent in a quarter of an
  hour, and only ten different wrong values of `REGISTER_PROBE_KEY`. After
  that, its requests for that probe, Runner or agent, or its registrations, are
  answered with `429` until the quarter of an hour ends, the right key
  included. A probe or Runner that still sends the key it had before a reset
  sends one wrong key however often it calls, so it is never refused for it.
  Keys sent from a private network address, which is where the bundled probes
  and Runner call from, are not counted at all, so nothing sent beside them can
  get them refused.
- **Every install runs a global Runner of its own.** A new `global-runner`
  service in Docker Compose, and a `globalRunner` deployment in the Helm chart,
  run the JavaScript steps of every project that picks no Runner of its own,
  each in a sandbox that reaches the internet only. It holds its own key,
  `GLOBAL_RUNNER_KEY`, which `npm start` and `npm run update` give a random
  value and the chart generates, and nothing else of the server's. Steps that
  pick a Runner keep it, and an existing runbook secret reaches it only once
  you turn its **Global Runners can use it** switch on. To turn it
  off, set `GLOBAL_RUNNER_REPLICAS=0` in `config.env`, or `globalRunner.enabled`
  to `false` in the chart. See
  [Global Runners](/docs/runbooks/agents#global-runners).
- **Runbook secrets and the credentials runbook steps used are runbook
  variables.** Runbooks have variables, as workflows do: global ones under
  **Runbooks → Settings → Global Variables**, which every runbook can use, and
  a runbook's own under its **Settings → Variables**. A variable is a plain
  value or a secret, which is encrypted, never read back and hidden in what
  steps print. Every runbook secret is now a secret global variable of the
  same name, with its value, its Runners and its switch for global Runners,
  now called **Global Runners can use it**, and `{{runbookSecrets.NAME}}`
  still reads it. An SSH step now runs a bash script and signs in with a
  secret variable, and a Kubernetes step is now a kubectl step that runs a
  script of kubectl commands with a kubeconfig variable. Every stored step
  was moved to that shape, with what its credential held copied into secret
  global variables, and does what it did. The credentials stayed, on the
  **AI Access** page under **Runbooks → Runners**, for OneUptime AI's own
  commands, and a moved Kubernetes step kept its credential and action, so a
  Runner older than this release still ran it as it did, until
  [runbook credentials were removed](#runbook-credentials-are-removed). A
  new kubectl step, and a moved one once its script or kubeconfig is
  changed, needs a Runner of this release: an older one fails such a step
  and says so, so update your Runners. See
  [Runbook Variables](/docs/runbooks/variables).
- **Visitors keep their own address in more setups.** OneUptime counts a
  visitor by the address they connect from, for its sign-in limits, its other
  limits per address and its IP allowlists. Its ingress now listens on IPv6 as
  well as IPv4, and IPv6 can be turned on for Docker Compose's network in
  `docker-compose.override.yml` (Docker Engine 27 or later), so that a visitor
  who comes over IPv6 keeps their own address instead of one Docker passes
  them on from. If a reverse proxy of your own on the same server is the way
  in, publish the ingress on `127.0.0.1` only
  (`ONEUPTIME_HTTP_PORT=127.0.0.1:8080`), so that visitors reach OneUptime
  through the proxy alone; `npm start` says so while it is still published
  on every address. With Helm,
  `nginx.service.externalTrafficPolicy: Local` keeps each visitor's address
  through a load balancer that passes it on; while that is unset,
  `helm install` and `helm upgrade` say so.
  **Admin Dashboard → OneUptime Health** says when several people sign in
  from one private network address. Networks and Services stay as they are
  until you set one of these. `NGINX_LISTEN_OPTIONS`, which nginx refused for
  any value, now works. See
  [Visitor addresses](/docs/installation/docker-compose#visitor-addresses).
- **A code repository picks its Runner, and Runners lose their AI code fix
  switch.** A repository's settings in Code pick the Runner AI works in it on,
  and one that picks none works on a global Runner while its project uses
  them. The upgrade carries each project's choice over: its repositories pick
  the Runner it had **Runs AI Code Fixes** on for (the one heard from most
  recently), and the switch is removed. A Runner now takes code work only for
  the repositories that pick it, and only it is given a token for them; one no
  repository picks takes none. See
  [Pick the repository's Runner](/docs/ai/ai-agent#pick-the-repositorys-runner).
- **OneUptime AI fixes with any runbook, or only the ones a rule allows, and a
  rule picks its Runner.** An auto remediation rule no longer asks
  **Fix With**: OneUptime AI fixes what it matches through the AI agent on the
  affected cluster or host, may run the project's runbook that fits - any of
  them, or only the **Runbooks** the rule names under **More fields** - and
  runs commands of its own on the **Runner** the rule picks there. With no
  rule, OneUptime AI also proposes the runbook that fits each new incident or
  alert, for your approval. A rule saved with **Fix With** set to
  **Runbooks** keeps starting its runbooks for every match
  (**Run them every time**). Runners lose their
  **Runs AI Remediation Commands** switch: picking a Runner for a rule, or for
  a Kubernetes cluster's AI access, is what lets OneUptime AI's commands run
  on it, and picking one that holds SSH credentials takes permission to read
  runbook credentials. The upgrade keeps every rule doing what it did: a rule
  that has AI compose commands and named no Runner names the Runners of its
  project it ran on, and picks the Runner it ran on as its Runner when there
  was just one. No Runner's switch changes, so a cluster bound to a Runner
  with it off asks you to choose the Runner again on its AI agent page. See
  [Which incidents are investigated and fixed](/docs/ai/ai-sre#which-incidents-are-investigated-and-fixed).
- **A runbook step asks for approval before it runs.** The approval switch sits
  on the step it holds back, **Require approval before running this step**,
  not on the step before it. The upgrade moves every runbook's approvals so
  each stops where it did: an approval after a step is an approval before the
  next step, an approval after a step that a Manual step follows is that
  Manual step's own stop, and one after the last step is a Manual step at the
  end, **Approve the result**. Runs already started finish as they started. In
  the API and Terraform the switch is `requireApprovalBeforeRunning`;
  `requireApproval` still works and means an approval after that step, so a
  Terraform configuration that turns it on plans one in-place update of
  `steps` after the upgrade, and applying it changes nothing about how the
  runbook runs. See
  [Failure handling and approvals](/docs/runbooks/authoring#failure-handling-and-approvals).
- **A code repository that picks no Runner follows the project's default
  Runner.** It used to work on a global Runner even in a project with a
  default Runner, and a repository the GitHub App imported started on a copy
  of the default, which a later default did not move. Now a repository that
  picks none works on the project's default Runner and moves with it, as a
  runbook step does; in a project with no default, it works on a global
  Runner as before. The upgrade keeps every repository where it works: one
  that picks none in a project that already has a default Runner picks
  **Global Runner** instead, and a repository that picked a Runner keeps it.
  In the API and Terraform, `isGlobalRunnerPicked` says a repository picked
  **Global Runner**. See
  [Pick the repository's Runner](/docs/ai/ai-agent#pick-the-repositorys-runner).
- **While the whole server requires SSO, the sign-in pages offer only SSO,
  and its global providers have one page.** With Require SSO to Sign In on
  for the whole server, the sign-in, single sign-on and sign-up pages show a
  button for each global SSO provider that is on, and no password, passkey,
  Microsoft sign-in or sign-up. The server refuses those too, a script
  that signs in with a password included, and only a master admin's
  password or passkey still signs them in, at `/accounts/admin-login`.
  Someone signed in with a password signs in with SSO to open a project, on
  a page that now also offers the global providers that sign people in to
  it. In the Admin Dashboard, the Global SSO and Global OIDC lists are one
  Single Sign-On page under Settings, with Require SSO to Sign In under the
  providers, and their old addresses open it. See
  [Global SSO](/docs/identity/global-sso#enforcing-sso).
- **A permission scoped to Owned reaches what its own team owns.** A team's
  permission scoped to **Owned** reached the resources the person acting, or
  any team of theirs, owned: someone on a team that may change the incidents
  it owns and on another that may only view the incidents it owns could
  change the second team's incidents too. Now each team's Owned permission
  reaches what the person owns and what that team owns, never what only
  another of the person's teams owns - for reading, changing and deleting a
  resource, for adding or removing its owners (so the first team cannot be
  made an owner of the second team's incidents that way), for a note or
  another record that takes its owners from the one it belongs to, and for
  telemetry. A custom role's Owned permission reaches what each team given
  the role owns. A permission over the whole project or limited to labels,
  and what a person owns themselves, reach what they did before. Someone who
  relied on another team's ownership needs their own team made an owner of
  those resources too, or a permission over the whole project. See
  [Scope](/docs/permissions/index#scope-how-far-an-allow-permission-reaches).
- **A team's permission limited to labels is limited to them again,
  whatever scope it is stored with.** The scope column arrived with the
  default All, so every permission an older install had limited to labels
  was stored as All, as is one an API or Terraform caller writes with labels
  and no scope - and every check read such a row as reaching the whole
  project, while the dashboard showed it as **Only resources with certain
  labels**. It now reaches what the dashboard shows: the resources carrying
  one of its labels. A team that should reach every resource needs the
  permission with no labels. Project Owner, Project Admin and the Settings
  and Billing roles reach the whole project as before.
- **Deleting a label removes the permissions limited to it alone.** A team's,
  an API key's or a custom role's permission whose every label is deleted
  reaches nothing once they are gone, but with no labels left it read as a
  permission over the whole project. It is now removed before the label is,
  which leaves what everyone may do as it was before the delete. A
  permission that keeps another of its labels stays.
- **A private incident, alert or episode is changed only through the teams
  that own it.** Someone on a team that may change incidents and on another
  team that owns a private incident and may only view it could change that
  incident through the first team: edit it, change its state, add notes,
  owners and roles, and delete it, from the dashboard, the API, bulk
  actions, Slack, Microsoft Teams and OneUptime AI. Now a private record is
  changed only with the permissions of the teams that own it, each with its
  own scope and labels, and of the people named as its owners, and the same
  goes for its notes, owners, state history, roles, links, episode members
  and calls. Its state history, public notes, roles, SLA and measurements
  are now read, like its other parts, only by those who may read it.
  Project Owners and Project Admins, and workflow steps, change every private
  record as before. A team that owns private records but holds no
  permissions lets its members see them and change none of them, and a
  pending invitation no longer shows a team's private records. Give the
  teams that own private records the permissions their members should act
  with, or make those members owners. See
  [Private incidents, alerts and episodes](/docs/permissions/index#private-incidents-alerts-and-episodes).
- See [API and endpoint changes](#api-and-endpoint-changes) above for the
  endpoints that moved or tightened, including
  `GET /api/global-config/license` and the license-server endpoints that
  self-hosted installs no longer serve.
:::

### Workflow steps act as a Project Admin

A workflow's Find, Create, Update and Delete steps, and its On Create, On Update and On Delete triggers, used to act as OneUptime itself: no permission, column or plan check applied to them. They now act as a **Project Admin** of the workflow's project, on the project's plan. See [What workflow steps can do](/docs/workflows/configuration#what-workflow-steps-can-do).

What changes for an existing workflow:

- A step that creates, changes or deletes a team, a team member, a team permission, a custom role or an API key permission is refused, whatever it would grant, **Project Owner** and **Project Admin** included: workflow steps don't change who has access to the project. A person who manages the project's teams and API keys makes those changes.
- A step that edited or deleted a feed entry, wrote a notification log, set a value OneUptime keeps for itself (a verified CNAME, a team's protection switches, the primary incident role, notified and reminder fields, who is on call now, an SLO's results, a private user's password reset token…) or moved a record to another parent is refused. The list is on that page.
- A **Create One Incident** step that declared from a template by sending `createdIncidentTemplateId` is refused. Pick the template under the step's **Incident Template** setting instead, and take `createdIncidentTemplateId` out of its **JSON Object**. The step then declares the incident from the template the way the dashboard does — everything the step sets wins, a state included — adds the template's owners, and records the template. The run log of a step still sending the column points to the setting. See [Declaring an incident from a template](/docs/workflows/components#declaring-an-incident-from-a-template).
- A step that selects who created a probe or an AI agent is refused.
- A step that names an SMTP server, a call and SMS provider, SNMP credentials, a video call connection, an API key or a runbook credential is refused - one that sets a status page's SMTP server, say, or grants an API key a permission. A step is never lent the read of settings that hold credentials: a person who may read them has to make that change. A step that keeps the one a record names already, or clears it, is not refused.
- On OneUptime Cloud, a step that creates or changes what the project's plan doesn't include is refused with the plan it needs, as the dashboard is.
- An Update step no longer writes the project: a record stays in its project, as before.

A refused step takes its **Error** output without making the refused change, and its run log names the step and the reason (a Create Many step stops at the record refused, keeping the ones it created before it). After the upgrade, look over your workflows' **Runs** for refused steps.

What does not change: the API, Terraform and the MCP server already held their callers to these checks, and still do, so nothing changes for them. Workflow steps that talk to other systems (API, Email, chat, Custom Code, AI) are not affected. Who may edit or run a workflow is unchanged.

The audit log now records the changes a workflow's steps make and names the workflow, by its name at the time. They used to be system events, recorded only when **Store System Events** was turned on. The two new audit log columns, `workflowId` and `workflowName`, are added on start; entries written before the upgrade read as before.

Slack and Microsoft Teams actions are held to the project's plan too: paging an on-call policy from chat on a plan that doesn't include on-call is refused with the plan it needs, as it is in the dashboard.

### IPv6 Ping, Port and SSL monitors

A Ping or Port destination pasted with surrounding whitespace — which is what
copying an address out of a looking glass or a router config gives you — used to
be stored truncated: `2001:518:2800:9::2 ` became the host `2001` with port
`518`. Both halves are legal, so nothing failed and no error was shown; the
monitor simply watched a host nobody typed. IPv4 addresses were never affected,
because there is no colon to split on. 14 fixes the parsing, together with IPv6
Ping monitors on macOS and FreeBSD probes failing instantly and permanently (and
being reported as real outages) and IPv6 SSL monitors failing with `ENOTFOUND`.

There is no migration for destinations already stored, so **re-open each IPv6
Ping, Port and SSL monitor after the upgrade and save it again**, and check the
destination it shows. Expect monitors that were failing permanently on macOS or
FreeBSD probes to start reporting the truth, which may resolve incidents or
raise new ones.

### Log and trace searches by attribute value use an index

Logs and traces filtered on an attribute value, such as `@http.route:/orders`
or a value clicked in the facet sidebar, used to read the attributes of every
log line or span in the time range. On a busy install, a search over a few
hours or more could stop at the 45-second query limit. 14 adds an index over
the attribute values of the log and span tables, so these searches read only
the parts of the table that can hold the value. The list, the chart, the facet
counts and the export return the same results as before, sooner.

It helps most with a value few rows carry, such as a request path or a user,
tenant, order or session id. A value most rows carry, such as `GET`, gains
little, and wildcards, contains, exclusions, comparisons and `@k:*` read as
much as before.

Nothing to do. On start, OneUptime adds the index to `LogItemV3` and
`SpanItemV3` without rewriting them, and indexes new logs and spans as they
arrive. ClickHouse then indexes the ones you already have in the background,
alongside ingestion and searches: it reads the attributes of every row once,
about the work of one search over everything you keep. Older days get faster
as it reaches them. The index adds a few percent to the size of these two
tables, 4% in our measurements.

To follow the background indexing, run this in `clickhouse-client`. It lists
each table still being indexed with the number of parts left, and nothing once
the indexing is done:

```sql
SELECT table, parts_to_do
FROM system.mutations
WHERE command LIKE '%idx_attribute_values%'
  AND NOT is_done;
```

If the indexing slows a very large install down, stop it (`oneuptime` is the
default cluster name):

```sql
KILL MUTATION ON CLUSTER 'oneuptime'
WHERE command LIKE '%idx_attribute_values%';
```

Days it has not reached are then searched as before, until they are merged
again or age out.

### Kubernetes agent chart: the Kubernetes AI agent

The `kubernetes-agent` chart now runs the **Kubernetes AI agent** by default:
one small, read-only pod (`component=ai-agent`, image
`oneuptime/agent`) that lets OneUptime AI run `kubectl` while it
investigates an incident or alert on that cluster. It replaces the in-cluster
Runner that `aiAccess.enabled=true` installed. It is not related to the AI
Agent retired in OneUptime 12
([If you ran the standalone AI Agent](#if-you-ran-the-standalone-ai-agent)).

- **Upgrade the OneUptime server before the chart.** The AI agent needs an API
  that older servers do not have. Against one, it logs "This OneUptime server
  does not have the Kubernetes AI agent API" and retries every 5 minutes —
  and the chart upgrade has already removed the old in-cluster Runner. Until
  you can upgrade the server, install the chart version that matches it
  (`--version <your OneUptime version>`).
- **Mirror the image, or opt out, if your upgrades wait.** The chart upgrade
  adds a pod that pulls `docker.io/oneuptime/agent`. If your
  nodes pull through a mirror or an image allowlist and you upgrade with
  `--wait` or `--atomic`, with Terraform or with Flux, mirror the image and set
  `aiAgent.image.repository` (and `aiAgent.imagePullSecrets` for a private
  registry), or pass `--set aiAgent.enabled=false`. Otherwise the pod never
  becomes ready, the upgrade times out, and `--atomic` rolls back the whole
  release.
- **`aiAccess` settings carry over.** Write access, the namespace list, the
  node-operations switch and `aiAccess.extraEnv` keep applying until you set
  the matching `aiAgent.*` value, which always wins. `aiAccess.enabled=false`
  does not turn the AI agent off — `--set aiAgent.enabled=false` does — and
  `aiAccess.image` and `aiAccess.resources` are not carried over.
- **Cluster AI settings are kept**, with two changes made by the server
  upgrade: a cluster whose Runner someone had unbound or deleted (the
  in-cluster Runner or any other) starts with kubectl access off, and
  **Automatic** or **Bypass approval** on a cluster whose project never
  turned on **Enable AI Command Execution** becomes **Ask for approval**.
- **To downgrade the chart, use `helm rollback`**, not
  `helm upgrade --version <older version>`: an older chart's schema refuses the
  `aiAgent` values stored on the release. Within a week of the upgrade, the
  rollback brings the in-cluster Runner back, and it reconnects on its own
  once the AI agent has stopped. After that, OneUptime may have removed the
  old Runner, and the rolled-back one is not used until you bind it to the
  cluster again with the API or Terraform (the cluster's **AI Access
  Runner**; a Project Owner, a Project Admin or **Edit AI Rule** may do
  it), or you upgrade the chart again.

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true
```

Use your own release name and namespace if they differ. The Kubernetes agent
page's [Upgrading the Agent](/docs/telemetry/kubernetes-agent#upgrading-the-agent)
has the details, and [AI SRE — Cluster access](/docs/ai/ai-sre#cluster-access-let-oneuptime-ai-run-kubectl)
explains what the agent may do and how to let it fix what it finds.

### What AI may do is set on the AI agent

Investigation and fixes on a Kubernetes cluster or an infrastructure resource
are now the AI agent's own settings — the chart's `aiAgent.investigation` and
`aiAgent.fixes`, or `ONEUPTIME_AI_INVESTIGATION` and `ONEUPTIME_AI_FIXES`
where a resource AI agent runs. The agent reports them, OneUptime applies
them, and the AI agent page shows them read-only: **Change** shows the
command for each option instead of saving anything.

- **Settings you chose stay.** A cluster or resource whose AI settings someone
  chose on its AI agent page keeps them until its agent's configuration names
  them. An agent or chart older than this release reports nothing, and the
  page sets them as before.
- **A configuration that names them wins.** OneUptime then refuses a change
  made anywhere else — the AI agent page, the API, Terraform — until the
  configuration stops naming them. The command allowlist stays on the page.
- **Nothing chosen yet: the agent's defaults.** Investigation on, and fixes
  **Ask for approval** when the agent has write access, else **Off**.
- A cluster whose AI commands run through a Runner you bound keeps its
  settings on the page.

[AI SRE — Cluster access](/docs/ai/ai-sre#cluster-access-let-oneuptime-ai-run-kubectl)
and [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#what-ai-may-do-set-by-the-agent)
have the commands.

### Runbook credentials are removed

The **AI Access** page under **Runbooks → Runners** is gone, and the runbook
credentials it held with it. They were how OneUptime AI's own commands reached a server
over SSH, or a Kubernetes cluster from a Runner outside it. Hosts and
Kubernetes clusters have AI agents of their own now, which run OneUptime
AI's commands with their own access, and runbook steps sign in with
[runbook variables](/docs/runbooks/variables).

What changes after the upgrade:

- **The credentials are deleted.** A runbook step that still named one is
  moved to secret runbook variables first, the way the move to variables
  moved the others, and runs as it did. One that cannot be moved, such as
  one whose key the server can no longer decrypt, is kept, and the log of
  the upgrade names it and says why. A Kubernetes step moved earlier
  keeps no credential or action for an older Runner any more: every kubectl
  step needs a Runner of 14.0.79 or later.
- **OneUptime AI runs no SSH command.** A plan that holds one is no longer
  approved, and a command queued before the upgrade fails, saying why. A
  host is fixed through its [AI agent](/docs/ai/infrastructure-ai-agents),
  or by a runbook whose SSH step signs in with a variable.
- **A cluster bound to a Runner outside it is cleared.** OneUptime AI reaches
  it through its Kubernetes AI agent, which the Kubernetes agent chart
  installs, and its AI settings follow that agent's configuration like any
  other cluster's. A cluster still bound to its previous in-cluster Runner
  keeps it until the chart is upgraded.
- **The four Runbook Credential permissions are removed** from every team,
  API key and custom role that held them. Nothing else they hold changes.
- **API and Terraform.** `RunbookCredential` and the Terraform resource
  `oneuptime_runbook_credential` are gone, and so is a Kubernetes cluster's
  `aiAccessCredentialId` (`ai_access_credential_id`). A save that gives a
  runbook step a `credentialId` is refused: write the step as a script that
  signs in with a variable.

The **AI Access** page's old address opens **Runbooks → Runners**.

### Enable AI is the only AI switch

**Project Settings → AI → AI Features** had three switches. **Enable
Auto-Remediation** and **Enable AI Command Execution (for Runners)** are gone:
auto-remediation and AI commands on Runners run whenever **Enable AI** is on.
Turning **Enable AI** off stops them along with every other AI feature,
including auto-remediation rules that start a runbook without AI. A project
that already has **Enable AI** off therefore stops running those rules after
the upgrade; turn **Enable AI** on to keep them.

The two switches used to hold some fixes back. So that nothing starts
changing your systems without a human when they disappear, the server
upgrade moves those fixes to asking first:

- In a project that had turned **Enable Auto-Remediation** off, **Full Auto**
  rules become **Suggest**, and clusters and resources set to **Automatic** or
  **Bypass approval** become **Ask for approval**.
- In a project that never turned on **Enable AI Command Execution**, **Full
  Auto** rules that let AI compose commands become **Suggest**. A Kubernetes
  cluster that AI reaches through a Runner you bound to it (with a Kubernetes
  credential) goes from **Automatic** or **Bypass approval** to **Ask for
  approval**. Clusters reached through the Kubernetes AI agent keep their
  mode, and so do resources: they never needed that switch.

Nothing is turned off. Rules, clusters and resources that one of the switches
kept quiet start proposing fixes, and each fix still waits for a human. To keep
auto-remediation out of a project, turn off **Enable AI**, or turn off **Fix
new incidents automatically** and **Fix new alerts automatically** (Incidents
or Alerts → AI → Settings; see [Fixing new incidents and alerts has a switch
of its own](#fixing-new-incidents-and-alerts-has-a-switch-of-its-own)). API clients and
Terraform configurations that set `enableAutoRemediation` or
`enableAiCommandExecution` (`enable_auto_remediation` or
`enable_ai_command_execution` in Terraform) should stop setting them.

### New projects start with every AI feature on

A project created after the upgrade starts with every AI feature switched on,
not only automatic incident and alert investigation: postmortem drafts
(Incidents → AI → Settings), and AI Insights with its fix pull requests and
auto-archiving of expected-denial exceptions (AI → Insights → Settings). The
pull requests OneUptime AI opens for incidents and alerts are part of fixing,
which starts off; see [The pull-request switches moved into the auto
remediation rules](#the-pull-request-switches-moved-into-the-auto-remediation-rules).

Projects that already exist keep the settings they have; the upgrade switches
nothing on. On also does not mean running: each feature still needs an LLM
provider (and AI credits on OneUptime Cloud), and the ones that open pull
requests need a connected repository and a Runner with the code-fix
capability. Turn any of them off on its settings page, or all of them with
**Enable AI**.

A project created through the API that sets one of these fields to `false`
keeps it off. The Terraform provider's default for these attributes is still
`false`, so a project created with Terraform starts with them off unless its
configuration sets them to `true`.

### AI has no limits by default

Every limit on the work AI does on its own is now opt-in, and a limit nobody
has set does not apply. Where an existing project left one of these settings
empty, it used to get a default and now gets no limit:

| Setting                                                                                                      | Before                                   | Now                                                   |
| ------------------------------------------------------------------------------------------------------------ | ---------------------------------------- | ----------------------------------------------------- |
| **Minimum Severity To Investigate** (alerts)                                                                 | The project's top two severity tiers     | Every severity                                        |
| **Re-investigation Cooldown (Minutes)** (incidents and alerts)                                               | 30 minutes                               | No cooldown: every incident and alert is investigated |
| **Max Concurrent Incident Investigations**, **Max Concurrent Alert Investigations**                          | 3, and a value you set was held to 1–25  | No limit: every investigation starts right away       |
| **Daily Incident AI Fix Task Limit**, **Daily Alert AI Fix Task Limit**                                      | 25 per UTC day                           | No limit                                              |
| AI work outside incidents and alerts: insight triage, and fix tasks for exceptions, insights and performance | 3 runs at once, 25 fix tasks per UTC day | No limit                                              |
| **Max Open Fix Pull Requests** (a repository's **Settings** page)                                            | 5                                        | No cap                                                |

Values a project already set are kept exactly, and nothing is migrated. They
work as before, except that a concurrency cap is no longer held to 25: it can
be any number from 1 up. Investigations only queue for a free slot in a lane
that has a cap, and a queued one still expires after 30 minutes. 0 still
pauses where it did: a daily fix task limit of 0 pauses that lane's fix tasks,
and a **Max Open Fix Pull Requests** of 0 blocks AI fix pull requests on that
repository. A cooldown is still held to at most 1440 minutes (a day).

To keep the old limits, set them yourself: **Minimum Severity To
Investigate**, the cooldown, the concurrency caps and the daily fix task limits
on **Incidents → AI → Settings** and **Alerts → AI → Settings**, and **Max Open
Fix Pull Requests** on each repository's **Settings** page. AI work outside
incidents and alerts has no setting, so it runs without these limits. Nothing
changes for the **Daily Incident AI Token Limit** and **Daily Alert AI Token
Limit** (0 still pauses that lane) or for the investigation time limit: they
were already unset by default, which means no limit.

The AI pages also changed in the Incidents and Alerts side menus. Each menu's
**AI** section, right after **Episodes** and folded until you open it, holds
everything OneUptime AI does for that signal type: **Insights** and **Logs**,
which are new, then **Settings**, the page that was called **Investigation**,
and **Auto Remediation Rules**, the page that was called **Remediation**. Their
addresses moved from `…/settings/ai` and `…/settings/auto-remediation-rules` to
`…/ai/settings` and `…/ai/auto-remediation-rules`. The old addresses open the
new pages, so bookmarks keep working.

### AI runs are held only to a time limit

A OneUptime AI run used to stop at fixed counts, such as 100 model calls and 300
tool calls for an investigation, and 40 model calls and 100,000 output tokens
for a code task. They are gone: a run now makes as many calls as its work needs,
for up to 120 minutes. An investigation whose time limit is unset, which used to
have none, now stops at 120 minutes too. Loop detection still stops an
investigation or an answer that goes in circles, and you can stop any run.

For an existing project, a hard question can now take more calls than before,
and so more tokens and, on OneUptime Cloud, more AI credits; the project's daily
limits still cap the day. To hold every run to less, set **Model Calls per
Run**, **Tool Calls per Run**, **Tokens per Run** or **Time Limit per Run
(Minutes)** on **Project Settings → AI → AI Features**, under **More settings**.
A run that reaches one answers with what it found and says which limit stopped
it. Nothing is migrated: no project had these settings before.

A Runner from before this release still stops a code task at 40 model calls and
100,000 output tokens; upgrade it to lift them.

### The AI Logs get an index for the daily AI limits

A project's daily AI limits (**Project Settings → AI → AI Features → More
settings**) and the incident and alert daily token limits add up the day's AI
Logs before every AI call. Until now that read every AI Log the project had
ever written, and a self-hosted install keeps them all. The upgrade adds an
index on the AI Logs (`LlmLog`), on the project and the time of each call, so
each check reads only that day's. The AI Logs page lists a project's logs
faster too.

Nothing to do: the index is built online during the upgrade
(`CREATE INDEX CONCURRENTLY`), and AI calls keep working while it builds. On a
large AI Logs table this takes a few minutes. The build waits at most two
minutes behind any one long-running transaction, such as a backup, and runs at
most fifteen. If it cannot finish, the upgrade still completes, the limits keep
working without the index, and the log says so and how to build it. Run this
on the OneUptime database, outside a transaction, at any time:

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT"
  ON "LlmLog" ("projectId", "createdAt");
```

If the log says an unfinished (INVALID) copy was left behind, drop it first
with `DROP INDEX CONCURRENTLY IF EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT";`.
That happens when a backup runs through the upgrade: the backup holds the
table until it finishes. An index you build this way before upgrading is kept
as it is.

On Helm with `migrate.hook: true`, `helm upgrade` waits for the migrations, by
default for 5 minutes. If your AI Logs table is very large, run this upgrade
with `--timeout 20m`.

### Fixing new incidents and alerts has a switch of its own

**Incidents → AI → Settings** and **Alerts → AI → Settings** each have a new
switch, **Fix new incidents automatically** and **Fix new alerts
automatically**. While it is off, nothing new of that kind is fixed: no
Kubernetes cluster or host fix, and no auto remediation rule. It starts off,
for new projects too, because it lets OneUptime AI change your
infrastructure. **Enable AI** still turns all of AI off at once.

The upgrade keeps every project fixing what it fixed before:

- The switch is on for incidents (or alerts) in a project that had an enabled
  auto remediation rule for them, or fixes on for any of its Kubernetes
  clusters or hosts. Everywhere else it is off.
- With rules set up, only the incidents that match one are fixed now. Until
  now OneUptime AI fixed every incident on the clusters and hosts it was
  linked to, whatever the rules said, so a project with enabled rules and
  fixes on for a cluster or host gets one more rule, **Fix every incident with
  OneUptime AI** (or **Fix every alert with OneUptime AI**), which matches
  every one and lets OneUptime AI fix it. Delete it to fix only what your
  other rules match.
- An auto remediation rule asks three questions now: which incidents (its
  conditions), **Fix With** (**OneUptime AI** or **Runbooks**) and **Approval**
  (**Ask before fixing** or **Fix without asking**). An existing rule with no
  AI setting is a **Runbooks** rule and runs its runbooks as before; one that
  let AI compose commands or pick a runbook keeps doing that. Their other
  settings (the command allowlist, the command Runners, the verification
  window and auto-resolve) are kept, and are set through the API or
  Terraform: the dashboard no longer shows them.
- The rules moved from a page of their own into **More settings** on the AI
  settings page, next to the new **Investigation Rules**, which narrow which
  incidents (or alerts) are investigated; with none, every one is.
  `…/ai/auto-remediation-rules` and `…/settings/auto-remediation-rules` open
  the AI settings page.

API clients and Terraform configurations can turn fixing on with the project's
`enableAutomaticIncidentRemediation` and `enableAutomaticAlertRemediation`
(`enable_automatic_incident_remediation` and
`enable_automatic_alert_remediation` in Terraform), and say what a rule fixes
with in its `remediationAction` (`OneUptimeAI` or `Runbooks`). A rule created
without one, with runbooks and no AI setting, is a **Runbooks** rule, as it
would have run before.

### The pull-request switches moved into the auto remediation rules

**Open a fix pull request when an investigation finds a code change** and
**Open a pull request that adds missing telemetry** are no longer switches
on **Incidents → AI → Settings** and **Alerts → AI → Settings**. Each auto
remediation rule has them instead, as **Fix pull requests** and **Telemetry
pull requests** under its **More fields**, both on for a new rule. A pull
request still opens on its own only while **Fix new incidents
automatically** (or **Fix new alerts automatically**) is on:

- With no rule, both pull requests open, in any connected repository.
- With rules, a pull request opens only for an incident (or alert) a rule
  matches, when a matching rule has it on, and only in the repositories the
  matching rules name under **Code Repositories**. A rule that names none
  allows every connected repository; investigation rules name the
  repositories OneUptime AI may read the same way.

Every project keeps its choice:

- A project with fixing off, or with both switches on, keeps its rules as
  they are, and their switches start on.
- A project with fixing on and a switch off has that switch turned off in
  each of its rules of that kind. With no enabled rule of that kind, it gets
  one, **All incidents** (or **All alerts**): it matches every one, fixes
  without asking the way OneUptime AI fixed with no rule, and holds the two
  switches as the project had them. Turn a switch on in it, or delete it,
  to open those pull requests.
- **Open Fix PR from this analysis** on an investigation is unchanged.

A rule's **Runner** lists your own Runners and **Global Runner**.
**AI agent on the cluster or host** is gone from it: commands on the affected
cluster or host always go through its AI agent, whatever the rule picks. A
rule that picked none reads **Global Runner** and fixes as before: OneUptime
AI runs no Bash commands on a global Runner.

API clients and Terraform configurations lose the project fields
`enableAutomaticIncidentCodeFixes`, `enableIncidentInstrumentationFixTasks`,
`enableAutomaticAlertCodeFixes` and `enableAlertInstrumentationFixTasks`
(`enable_automatic_incident_code_fixes` and the rest in Terraform): remove
them from your configuration. An auto remediation rule's
`openCodeFixPullRequests` and `openTelemetryPullRequests`
(`open_code_fix_pull_requests` and `open_telemetry_pull_requests`) are `true`
unless you set them, and a rule of either kind names its repositories in
`codeRepositories` (`code_repositories`), empty for every connected
repository.

### Investigation rules and auto remediation rules are now AI rules

**Incidents → AI → Settings** and **Alerts → AI → Settings** had two tables of rules under **More settings**: investigation rules, which narrowed which incidents (or alerts) OneUptime AI investigates, and auto remediation rules, which narrowed which it fixes and how. There is no fixing without investigating, so they are one table now, **AI rules**: a rule's conditions are written once, and the rule says when OneUptime AI investigates what it matches, and whether and how it fixes it. See [Which incidents are investigated and fixed](/docs/ai/ai-sre#which-incidents-are-investigated-and-fixed).

The upgrade keeps every project's AI doing what it did, for incidents and for alerts alike:

- An investigation rule and an auto remediation rule that match the same incidents — the same conditions, both enabled or both disabled — and allow the same MCP servers, code repositories and LLM provider become one rule: the auto remediation rule, which now investigates too, after the investigation rule's wait. It keeps its name, fix, runbooks, Runner and pull-request switches.
- Every other investigation rule becomes an AI rule that investigates and does not fix, with its name, conditions, wait, MCP servers, code repositories and LLM provider.
- Every other auto remediation rule fixes as before. Where an enabled investigation rule decided what is investigated, it does not investigate — its **Investigates and fixes** column says **Doesn't investigate** — so what is investigated does not change. Where none did, it investigates too, unless it picks an LLM provider; and if an enabled rule now investigates, the project also gets **Investigate every incident** (or **Investigate every alert**), which investigates every one and fixes nothing, so every incident is still investigated — unless a rule that investigates matches every one already.
- Where an enabled investigation rule decided what is investigated and no enabled auto remediation rule decided what is fixed, every incident was fixed while fixing was on. A project with fixing on gets **Fix every incident** (or **Fix every alert**), which fixes every one the way OneUptime AI did with no rule and does not investigate; a project with fixing off gets no rule that fixes. If you turn fixing on there later, add a rule that fixes first: with rules set up, OneUptime AI fixes only what a rule that fixes matches.

API clients and Terraform configurations: an AI rule is an `AutoRemediationRule`, at `/api/auto-remediation-rule`, with the route, permissions and ids the auto remediation rules had. `investigates` and `fixes` say what it does — `false` and `true` unless you set them, so a client written before still creates rules that only fix — and `onlyIfOpenAfterMinutes` is its wait. In Terraform it is `oneuptime_ai_rule`; `oneuptime_auto_remediation_rule` still works, deprecated, and a `moved` block switches a rule over without replacing it. The investigation rules' route, `/api/ai-investigation-rule`, answers `410 Gone` with what to use instead, and `oneuptime_investigation_rule` is gone: write such a rule as an `oneuptime_ai_rule` with `investigates` set to `true` and `fixes` set to `false`.

The rules' permissions are the auto remediation rules', renamed **Create AI Rule**, **Edit AI Rule**, **Delete AI Rule** and **Read AI Rule**. A custom role that has them may now also manage rules that only investigate, which took a Project Owner or a Project Admin before.

### Verify the edition and the license

- The **edition label in the Admin Dashboard header** names the edition that is
  running, and on the Enterprise Edition the license status with it.
- **Compose:** `docker compose images` lists the tags you are running — every
  OneUptime image carries the `enterprise-` prefix on the Enterprise Edition.
- **Helm:** `kubectl get pods -n <namespace> -o jsonpath='{..image}'` prints the
  images the pods run; the same prefix rule applies.
- The SCIM endpoints tell the two cases apart: `404` means this image has no
  `ee/` in it (the Community Edition), while `402` or `403` means the
  Enterprise Edition is running with a license that needs attention.

### Rolling back to 13

- Both editions and both releases read the same data, and the only schema change
  is a nullable column 13 ignores, so rolling the images back needs no database
  work.
- **Docker Compose:** check out the 13 release you ran
  (`git checkout 13.0.8`), set `APP_TAG` to it (`13.0.8`, or
  `enterprise-13.0.8`), and run `npm run pull` and `npm start`:
  `npm run rollback` goes back only as far as 14.0.94. On 13 it is
  `IS_ENTERPRISE_EDITION=true` that turns the enterprise features on, so put it
  back if you had it.
- **Helm:** `helm rollback my-oneuptime`, or pin `image.tag` to `13.0.8`.
- Your enterprise configuration is not touched by running 14, so a rollback
  finds it as it was.

> [!TIP]
> On the Enterprise Edition, activate the license on the day you upgrade
> rather than at the end of the trial. Activation is what keeps SCIM
> provisioning and audit logging running, and the trial is counted from this
> upgrade, not from your original install date.

## Upgrading from OneUptime 12 → 13

OneUptime 13 replaces Redis with [Valkey](https://valkey.io) as the bundled
cache and queue engine. Redis 7.4 left the BSD licence and most of the original
Redis contributors moved to Valkey, which is a fork of Redis 7.2 and speaks the
same wire protocol. Nothing above the socket changed — and you can still point
OneUptime at a real Redis, or at a managed Redis-compatible service, if you
prefer.

Everything you configure is now named for it: the settings are `VALKEY_*`, the
Helm values are `valkey:` / `externalValkey:`, and the Kubernetes objects are
`<release>-valkey*`. **Every old name still works**, so an untouched
`config.env` or `values.yaml` upgrades and keeps running. There is no
configuration you are required to edit, and no data to migrate — the cache is
not a source of truth, and Postgres and ClickHouse are untouched.

What you need to do depends on how you deployed:

- **Docker Compose:** upgrade the usual way, with one flag that matters — see
  [Docker Compose upgrades](#docker-compose-upgrades).
- **Helm:** no values change, but the cache pod is recreated and comes back
  empty — see [Helm upgrades](#helm-upgrades).
- **You point OneUptime at a cache you run yourself** (managed Redis,
  ElastiCache, Memorystore, your own Valkey): read [If you run your own
  cache](#if-you-run-your-own-cache). This is the one setup that can quietly
  stop reaching your server.
- **You have dashboards, alerts, network policies or scripts keyed on the
  Kubernetes object names:** those names change — see
  [Helm upgrades](#helm-upgrades).

### What changed, and what did not

| | Until 12 | From 13 |
| --- | --- | --- |
| Engine | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| Settings | `REDIS_*` | `VALKEY_*` — `REDIS_*` still read |
| Compose service | `redis` | `valkey` — still answers to the hostname `redis` |
| Helm values | `redis:`, `externalRedis:` | `valkey:`, `externalValkey:` — old keys still applied |
| Kubernetes objects | `<release>-redis`, `<release>-redis-master` | `<release>-valkey`, `<release>-valkey-master` |
| Generated Secret | `redis-password` in `<release>-redis` | `valkey-password` in `<release>-valkey` |
| External cache Secret | `<release>-external-redis` | `<release>-external-valkey` |

The ten renamed settings are `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_DB`,
`VALKEY_USERNAME`, `VALKEY_PASSWORD`, `VALKEY_IP_FAMILY`, `VALKEY_TLS_CA`,
`VALKEY_TLS_CERT`, `VALKEY_TLS_KEY` and `VALKEY_TLS_SENTINEL_MODE`. Where a
setting is present under both spellings the app prefers the `VALKEY_*` one. The
Helm chart resolves the collision the other way round: a legacy `redis:` key
wins over the new default, so a values file you never touched keeps behaving
exactly as it did.

**The cache restarts once**, on both deployment paths, because the container is
replaced, and it comes back empty: nothing the old one held is carried over.
Cached values are gone, and BullMQ jobs that were waiting, delayed or backing
off are lost. Repeatable and cron jobs re-register themselves on reconnect.
Upgrade at a quiet moment if in-flight telemetry or workflow retries matter to
you.

### Docker Compose upgrades

The standard update is all you need:

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **Use `--remove-orphans` if you run compose by hand.** `npm run update` and
  `npm run start` already pass it, and it is what removes the old `redis`
  container. Leave that container running and two containers answer to the
  hostname `redis` — connections land on the stale one at random.
- **Your `config.env` is not rewritten.** `npm run update` normally appends any
  setting it finds in `config.example.env` and your file lacks, but it
  recognises these ten as renames and leaves your values — including your
  `REDIS_PASSWORD` — exactly where they are. It prints which ones it kept.
- Renaming your own keys to `VALKEY_*` is optional and safe to do later. Set
  only one spelling per setting.
- **If you set cache variables in a `docker-compose.override.yml`, rename them
  to `VALKEY_*`.** The base file now sets `VALKEY_HOST` from your `REDIS_HOST`,
  and the app reads `VALKEY_HOST` first, so an override that sets only
  `REDIS_HOST` no longer wins.

### Helm upgrades

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **No values change is needed.** `redis:` and `externalRedis:` still work —
  whatever you set under them is layered on top of the new `valkey:` /
  `externalValkey:` defaults — and `helm upgrade` prints a `DEPRECATED VALUES`
  notice listing the old keys it found. Rename them when convenient.
- **Nothing rotates.** The chart reads the password out of your existing
  `<release>-redis` Secret and carries it into `<release>-valkey`, rather than
  minting a new one.
- **Both old Secrets are kept.** `<release>-redis` and, if you bring your own
  cache, `<release>-external-redis` are annotated
  `helm.sh/resource-policy: keep`, so they stay behind holding now-unused
  copies. Delete them once the upgrade has stuck — but read
  [Rolling back](#rolling-back-to-12) first.
- **Object names change.** Update anything keyed on `<release>-redis` or
  `<release>-redis-master`: Grafana dashboards, alert rules, NetworkPolicies,
  ServiceMonitors, backup jobs.
- The Service is also published under its old name, `<release>-redis-master`,
  so pods that have not rolled yet reconnect on their own instead of resolving
  nothing for the length of the rollout. Set `valkey.legacyServiceAlias: false`
  to drop it once every workload has rolled.
- **If you had `persistence.enabled: true`**, the new StatefulSet claims a fresh
  `data-<release>-valkey-0` volume. The old `data-<release>-redis-0` never held
  anything, so delete it to stop paying for it.

### If you run your own cache

Pointing OneUptime at a cache it does not run is still fully supported, and the
server on the other end can be Valkey, Redis, or a managed Redis-compatible
service. What changes is the name of the block that configures it.

- Rename `externalRedis:` to `externalValkey:` in your values file. Optional —
  the old key is still applied — but it is what the chart documents now.
- The chart re-renders the Secret under the new name, `<release>-external-valkey`.
  The old `<release>-external-redis` is kept and no longer updated, so if any of
  your own manifests reference it by name, repoint them.
- **`extraEnv` overrides stop reaching the cache — this one fails silently.** If
  you point at a managed cache with `extraEnv: [{name: REDIS_HOST, ...}]`
  instead of the `externalValkey:` block, your entry still wins the `REDIS_HOST`
  slot, but the app now reads `VALKEY_HOST` first — and the chart sets that to
  its own in-cluster cache. Your override is present in the pod spec and
  ignored. Rename those entries to `VALKEY_*`, or move the settings into
  `externalValkey:`, which is the supported way. `helm upgrade` warns about
  chart-wide `extraEnv` entries; it cannot see per-service
  `<service>.extraEnv` lists, so check those yourself. The Compose equivalent is
  an override file that sets only `REDIS_HOST`.

### Verify the upgrade

- **Admin Dashboard → OneUptime Health → Valkey** should read Connected, with a
  memory figure. This is the same reachability check the health warning emails use.
- **Compose:** `docker compose ps` lists a `valkey` service and no `redis`
  container.
- **Helm:** `kubectl get pods,svc -n <namespace>` shows `<release>-valkey-0`
  Running and the `<release>-valkey-master` Service. Run
  `helm get notes my-oneuptime` to replay the deprecation notices the upgrade
  printed.
- For a deeper look, `HelmChart/Public/diagnose.sh` reports cache memory,
  evictions and connectivity, and understands both the old and new object names.

### Rolling back to 12

- **Helm:** `helm rollback` works, because the 12 chart finds the
  `<release>-redis` Secret it created still in place and reuses its password.
  This is why the old Secrets are kept — do not delete them until you are
  confident you are staying on 13.
- **Docker Compose:** keep the `REDIS_*` spelling in `config.env` until you are
  confident. OneUptime 12 reads only `REDIS_*`, so rolling back a `config.env`
  whose keys you renamed leaves the cache with no configured password, and it
  starts wide open on the compose network with the app unable to authenticate.
  Keeping both spellings, with identical values, also works.
- Rolling back restarts the cache again, with the same cold-start cost.

### Names that stayed Redis on purpose

These are not oversights, and none of them need action:

- **The API keeps its shape.** `components.redis` and `summary.redis` in the
  instance health payload, the `/api/admin/health/redis` route, and the `redis`
  engine value in the admin Query Console are wire keys, not display text.
  Anything you have scripted against them keeps working.
- **Redis-protocol vocabulary:** `redis-cli`, the `redis_version` field in
  `INFO`, and the stored memory-baseline key that the health notifications
  compare against. Renaming that key would discard every instance's history.
- **The default hostname stayed `redis`** up to 18.7, for hand-written manifests
  and bare `docker run` setups that set neither `VALKEY_HOST` nor `REDIS_HOST`.
  From 19.0.0 there is none: see
  [What you need to do for 19](#what-you-need-to-do-for-19).
- Internal class names and Postgres column names, which no reader sees and whose
  rename would cost a migration.

## Upgrading from OneUptime 11 → 12

OneUptime 12 merges two components into one. The **Runbook Agent** (the
container you installed on your own hosts to execute runbook steps) and the
**AI Agent** (the service that worked on AI code fixes) are now a single
component: the **OneUptime Runner**, shipped as the `oneuptime/runner`
Docker image. The old `oneuptime/runbook-agent` and `oneuptime/ai-agent`
images are no longer built or published — existing tags remain pullable,
but they will never receive another update.

A Runner is one installed container that can hold several **capabilities**,
toggled per Runner in the dashboard: **Runs Runbooks** (on by default),
**Runs AI Code Fixes** (off by default), and **Runs AI Remediation Commands** (off by
default). Capability changes are adopted on the Runner's next heartbeat —
no restart needed. See [Runners](/docs/runbooks/agents) for how the
component works day to day.

What you need to do depends on how you deployed:

- **Everyone:** read [What happens automatically](#what-happens-automatically)
  and [Dashboard pages moved](#dashboard-pages-moved).
- **You installed Runbook Agents on your hosts:** redeploy them onto the new
  image — see [Redeploy your Runbook Agents](#redeploy-your-runbook-agents).
- **Docker Compose:** environment variable renames plus **one
  security-relevant step** — see [Docker Compose deployments](#docker-compose-deployments).
- **Helm:** a values-file rename that fails validation if skipped — see
  [Helm deployments](#helm-deployments).
- **API keys that were granted agent permissions directly:** re-grant them —
  see [Permissions: teams migrate, API keys do not](#permissions-teams-migrate-api-keys-do-not).

### What happens automatically

No manual database work. On first boot, v12 runs a migration that:

- Renames the Postgres tables and columns (`RunbookAgent` → `Runner`,
  `RunbookAgentJob` → `RunnerJob`, plus the owner, label, and join tables to
  match). Runner ids, keys, and job history are untouched — this is a
  rename, not a re-registration.
- Migrates every **team** permission grant from the old `…RunbookAgent…`
  permission names to the new `…Runner…` names, so team roles keep working
  without reassignment. (Direct API-key grants are the exception — see below.)

The API stays compatible too:

- Requests to `/api/runbook-agent`, `/api/runbook-agent-job`,
  `/api/runbook-agent-owner-team`, and `/api/runbook-agent-owner-user` are
  rewritten server-side onto their `/runner…` equivalents, so existing
  scripts keep working.
- The agent-facing ingest path `/runbook-agent-ingest` is still served
  alongside the new `/runner-ingest`, so **Runbook Agent containers you have
  not redeployed yet keep heartbeating and executing Bash and JavaScript
  steps** against a v12 server. Each one logs a deprecation warning on the
  server naming the agent that should be redeployed.

### Redeploy your Runbook Agents

Your existing agents keep running Bash and JavaScript steps unchanged, so
this does not block the upgrade — but do it soon after:

- **SSH and Kubernetes steps (new in v12) fail on old agents.** The server
  does not exclude old agents from claiming them: an agent still on the
  `runbook-agent` image will claim an SSH or Kubernetes job and fail it with
  `Unsupported step type` — typically mid-incident, when the runbook runs.
  Redeploy the agent **before** authoring SSH or Kubernetes steps that
  target it.
- The old image receives no further updates of any kind.

Redeploying means re-running the install command with the new image and
variable names. The agent's id and key are **unchanged** (same database
row) — swap the names, keep the values:

```bash
docker rm -f oneuptime-runbook-agent

docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<agent-id> \
  -e ONEUPTIME_RUNNER_KEY=<agent-key> \
  -e ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

(Or open the Runner in **Runbooks → Runners** and use **Show setup
instructions** for a pre-filled command.)

If you tuned the agent with environment variables, rename them — the old
names are **silently ignored** by the new image:

| Old (Runbook Agent)                     | New (Runner)                              |
| --------------------------------------- | ----------------------------------------- |
| `RUNBOOK_AGENT_ID`                       | `ONEUPTIME_RUNNER_ID`                     |
| `RUNBOOK_AGENT_KEY`                      | `ONEUPTIME_RUNNER_KEY`                    |
| `RUNBOOK_AGENT_POLL_INTERVAL_MS`         | `ONEUPTIME_RUNNER_POLL_INTERVAL_MS`       |
| `RUNBOOK_AGENT_HEARTBEAT_INTERVAL_MS`    | `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS`  |
| `RUNBOOK_AGENT_JOB_HEARTBEAT_INTERVAL_MS`| `ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_CONCURRENCY`              | `ONEUPTIME_RUNNER_CONCURRENCY`            |

### If you ran the standalone AI Agent

The **Settings → AI → AI Agents** page is gone and the `oneuptime/ai-agent`
image is no longer built. If you had installed an AI Agent container
yourself, replace it with a Runner:

:::steps
1. Create a Runner under **Runbooks → Runners** and install it with the
   command from **Show setup instructions**.
2. Enable **Runs AI Code Fixes** on it. The change is picked up on the next
   heartbeat.
:::

Old AI Agent credentials still boot the new `oneuptime/runner` image
through a legacy fallback (code fixes only, with a logged warning telling
you to create a real Runner) — treat that as a bridge during the migration,
not a destination.

### Docker Compose deployments

The compose service `ai-agent` is now `runner`. If you upgrade with the
standard `npm run update` flow, the new variables are appended to your
`config.env` automatically and the stack boots — but read the key warning
below. The renames, if you manage `config.env` or overrides by hand:

| Old                              | New                                |
| -------------------------------- | ---------------------------------- |
| `AI_AGENT_KEY`                   | `ONEUPTIME_RUNNER_KEY`             |
| `AI_AGENT_ONEUPTIME_URL`         | `ONEUPTIME_RUNNER_ONEUPTIME_URL`   |
| `AI_AGENT_PORT`                  | `ONEUPTIME_RUNNER_PORT`            |
| `DISABLE_TELEMETRY_FOR_AI_AGENT` | `DISABLE_TELEMETRY_FOR_RUNNER`     |

The old `AI_AGENT_*` lines can stay in `config.env`; nothing reads them
anymore.

**Important — set `ONEUPTIME_RUNNER_KEY` to a random value.** The template
merge appends it with the literal placeholder
`please-change-this-to-random-value`; your old `AI_AGENT_KEY` value is
**not** carried over. This key registers the instance-wide Runner and
authenticates the AI code-fix protocol — including minting repository
access tokens — so leaving the publicly known placeholder in place is a
security hole. Before starting v12, set it to a long random value (reusing
your old `AI_AGENT_KEY` value is fine).

**Remove the orphaned `ai-agent` container.** `npm start` runs compose with
`--remove-orphans` and cleans it up. If you run `docker compose up -d` by
hand, add `--remove-orphans` (or `docker rm -f` the old container) —
otherwise the old AI Agent keeps running and keeps claiming code-fix work
alongside the new Runner.

### Helm deployments

- Rename the `aiAgent:` block in your values overrides to `runner:`. All
  subkeys (`enabled`, `replicaCount`, `resources`, `keda`, and so on) are
  unchanged. This is a hard break: the chart schema rejects unknown keys,
  so `helm upgrade` **fails validation** while an `aiAgent:` block remains.
- Workload names change from `<release>-ai-agent` to `<release>-runner` —
  update anything keyed on the old names (dashboards, alerts, network
  policies).
- The release secret key changes from `ai-agent-key` to `runner-key`. A
  fresh key is generated on upgrade and the in-cluster Runner re-registers
  itself automatically, so there is nothing to do unless something external
  referenced the old secret value.
- Deliberately unchanged: the KEDA scaling metric is still named
  `oneuptime_ai_agent_queue_size` — do not rename it in custom scalers.

### Permissions: teams migrate, API keys do not

Twelve permissions were renamed (`CreateRunbookAgent` → `CreateRunner`,
`EditRunbookAgent` → `EditRunner`, `DeleteRunbookAgent` → `DeleteRunner`,
`ReadRunbookAgent` → `ReadRunner`, and the same four verbs for
`…RunbookAgentOwnerTeam` → `…RunnerOwnerTeam` and
`…RunbookAgentOwnerUser` → `…RunnerOwnerUser`). Grants held through
**teams** are migrated automatically. Grants attached **directly to an API
key** are not — a key that held one of these twelve permissions loses that
access after the upgrade. Re-grant the new `…Runner…` permissions on those
keys in the dashboard. The `RunbookSecret`, `RunbookCredential`, and
`RunbookExecution` permission families kept their names.

Separately, v12 closes a hole: starting a runbook execution now requires
an authenticated caller with `ProjectOwner`, `ProjectAdmin`,
`ProjectMember`, `CreateRunbookExecution`, `RunbookAdmin`, or
`RunbookMember` — advancing or cancelling one also accepts
`EditRunbookExecution`. Unauthenticated triggering no longer works, and
read-only roles (for example `RunbookViewer`) can no longer start runs —
API automation that triggers runbooks needs `CreateRunbookExecution`.

### Dashboard pages moved

There are no redirects from the old URLs — update bookmarks and internal
wiki links:

| Page                    | Old location                             | New location                              |
| ----------------------- | ---------------------------------------- | ----------------------------------------- |
| Runners (was "Agents")  | Runbooks → Settings → Agents (`…/runbooks/settings/agents`) | Settings → Runners (`…/settings/runners`) |
| Runner Credentials      | Runbooks → Settings → Credentials (`…/runbooks/settings/credentials`) | Settings → Runner Credentials (`…/settings/runner-credentials`) |
| AI Agents               | Settings → AI → AI Agents (`…/settings/ai-agents`) | Removed — Runners with the **Runs AI Code Fixes** capability replace it |

Runbook Secrets stays where it was, under Runbooks → Settings → Secrets.

That is where the pages were in 12 and 13. In 14 the two Runner pages moved
again, to **Runbooks → Runners** (`…/runbooks/runners`) and **Runbooks →
Runners → Credentials** (`…/runbooks/runner-credentials`); the 12 and 13 URLs
in the table redirect there. See [Other changes in 14](#other-changes-in-14).

### New in 12, nothing to enable by accident

v12 adds AI-composed remediation commands: the AI can propose a command
plan and hand it to a Runner for execution. Everything about it is off by
default and stays off until you opt in twice — the project-level **AI
command execution** setting and the per-Runner **Runs AI Remediation Commands**
capability must both be enabled, and only runbooks/rules you configure for
it participate. Upgrading changes nothing here.

> [!TIP]
> As with every major upgrade, back up Postgres before upgrading (a
> rollback to v11 means restoring that backup), test in staging first, and
> upgrade step-by-step — 11 → 12, do not skip from older majors.

## Upgrading from OneUptime 10 → 11

OneUptime 11 has two changes that need your attention before you upgrade:

1. **SCIM provisioning and team compliance settings moved to the Enterprise
   Edition** — if you use them on a self-hosted Community build, read this
   first.
2. **The ClickHouse telemetry storage was rebuilt** — relevant if you want to
   carry historical telemetry forward.

This page explains both — what changes, who needs to act, and (for the
telemetry rebuild) every query needed to migrate history.

### SCIM and team compliance settings now require the Enterprise Edition

In v11, the following access-management features moved to the **OneUptime
Enterprise Edition** and are no longer part of the free, open-source
(Community) build:

- **SCIM user provisioning** — project and status page
- **Team compliance settings**

SAML SSO, OpenID Connect (OIDC) and global (instance-wide) SSO, for both
project login and status-page login, are part of the Community Edition — see
[Community and Enterprise Edition images](#community-and-enterprise-edition-images).

**What you'll see after upgrading:** if you configured SCIM or team compliance
settings on a Community Edition build, the settings pages show an upgrade
prompt instead of the configuration form, and the configuration can no longer
be changed. Your existing configuration is **preserved in the database** —
nothing is deleted — and it works again as soon as the instance runs the
Enterprise Edition.

**Availability:**

- **Self-hosted:** requires the **Enterprise Edition** build.
- **OneUptime Cloud:** requires the **Scale** plan (or above).

**If you rely on SCIM and self-host**, email
[support@oneuptime.com](mailto:support@oneuptime.com) for an Enterprise Edition
license, mention that you upgraded from v10 to v11, and we'll help you get it
back online. If your team is mid-upgrade and this is blocking provisioning,
contact us before upgrading production so we can plan it with you.

### What changes in v11 (telemetry storage)

Telemetry (logs, traces, metrics, exceptions, profiles, monitor logs,
audit logs) moves to new ClickHouse tables with time-based partitioning,
per-column compression codecs, and the new entity-model columns:

| Old table             | New table             |
| --------------------- | --------------------- |
| `LogItemV2`           | `LogItemV3`           |
| `MetricItemV2`        | `MetricItemV3`        |
| `SpanItemV2`          | `SpanItemV3`          |
| `ExceptionItemV2`     | `ExceptionItemV3`     |
| `ProfileItemV2`       | `ProfileItemV3`       |
| `ProfileSampleItemV2` | `ProfileSampleItemV3` |
| `MonitorLogV2`        | `MonitorLogV3`        |
| `AuditLogV1`          | `AuditLogV2`          |

Two columns are renamed on every telemetry table: `serviceId` →
`primaryEntityId` and `serviceType` → `primaryEntityType`. This is a hard
rename — **if you query the OneUptime analytics API directly with
`serviceId`/`serviceType` filters, update them to the new names.**
Dashboards, monitors, and alerts inside OneUptime are migrated
automatically.

The cut is **forward-only**: the new tables start empty, all telemetry
ingested after the upgrade lands in them immediately, and history fills
back in naturally as time passes. The old tables are **dropped
automatically** during the upgrade to reclaim their disk — if you want
the option of carrying history forward, rename them **before**
upgrading ([Before upgrading, rename the old tables](#before-upgrading-rename-the-old-tables)).

> [!IMPORTANT]
> **Already on 11.0.0 or 11.0.1?** Those releases kept the old tables
> (they drained via TTL, and the copy could be run "any time after the
> upgrade"). Any later update **drops them at boot**. If you still want
> the history copy and have not done it yet, rename the old tables
> ([Before upgrading, rename the old tables](#before-upgrading-rename-the-old-tables)) before applying the update.

### Who needs to do anything

- **Fresh installations:** nothing to do.
- **Upgrades that don't need pre-upgrade telemetry in the UI:** nothing to
  do. Telemetry pages simply show data from the upgrade moment onward;
  the old tables are dropped during the upgrade.
- **Upgrades that want pre-upgrade telemetry visible:** rename the old
  tables **before** the upgrade ([Before upgrading, rename the old tables](#before-upgrading-rename-the-old-tables)), then run the manual copy
  any time after it.

As always: upgrade major versions step-by-step (10 → 11, do not skip),
and take backups of Postgres and ClickHouse before upgrading.

### Optional: carry telemetry history forward

The first step runs **before the upgrade**; every step after it runs
**after the upgrade has fully booted** (the new tables and their
materialized views must exist). Connect directly on your ClickHouse
host — the native protocol has no HTTP timeouts, so multi-hour statements
are fine:

```bash
clickhouse-client --database oneuptime
```

Good to know before starting:

- The copy is safe to run while OneUptime is live. New telemetry writes
  to the new tables independently; copied history fills in behind it.
- Expect hours at large scale (hundreds of GB).
- Every statement below carries an `insert_deduplication_token`, and the
  new tables ship with a deduplication window — so **re-running a
  statement that failed partway is safe** (already-inserted blocks are
  skipped, including in the metric rollups), provided you re-run it
  reasonably soon. Under heavy live ingest the window (last 10,000 insert
  blocks per table) eventually evicts old tokens.
- Copying metrics also rebuilds the pre-aggregated dashboard rollups
  automatically (each copied row re-feeds the rollup materialized views)
  — this makes the metric copy slower than the others; run it last.

:::details The copy, step by step
:::steps
#### Before upgrading, rename the old tables

The upgrade drops the old tables at boot, so move the ones you want to
copy from out of its reach first. Stop OneUptime (scale the deployment
down) so nothing is writing to or able to recreate them, then rename —
`RENAME TABLE` is an instant metadata operation, and `IF EXISTS` lets
the batch skip tables your installation never had (deployments older
than mid-10.0.x may lack `AuditLogV1` or some `…V2` tables entirely —
there is no history of that type to copy):

```sql
RENAME TABLE IF EXISTS LogItemV2 TO LogItemV2_backup;
RENAME TABLE IF EXISTS MetricItemV2 TO MetricItemV2_backup;
RENAME TABLE IF EXISTS SpanItemV2 TO SpanItemV2_backup;
RENAME TABLE IF EXISTS ExceptionItemV2 TO ExceptionItemV2_backup;
RENAME TABLE IF EXISTS ProfileItemV2 TO ProfileItemV2_backup;
RENAME TABLE IF EXISTS ProfileSampleItemV2 TO ProfileSampleItemV2_backup;
RENAME TABLE IF EXISTS MonitorLogV2 TO MonitorLogV2_backup;
RENAME TABLE IF EXISTS AuditLogV1 TO AuditLogV1_backup;
RENAME TABLE IF EXISTS MetricItemAggMV1mByHost TO MetricItemAggMV1mByHost_backup;
```

Then upgrade and let OneUptime boot fully before continuing.

> [!WARNING]
> If you roll back to v10 after renaming (v10 recreates empty old-name
> tables at boot), rename the `_backup` tables back to their original
> names before restarting v10 — otherwise telemetry ingested during the
> rollback lands in the recreated tables and is dropped at the eventual
> upgrade.

#### List the source partitions

Each old table has at most 16 partitions. For each source table:

```sql
SELECT DISTINCT _partition_id FROM LogItemV2_backup ORDER BY _partition_id;
```

#### Generate the copy statement

Column sets can differ slightly between installations (older deployments
may lack recently added columns), so generate the statement from your
live schema rather than copy-pasting a fixed one. Set `src` and `dst` in
the `WITH` clause to one of the table pairs from the table above (the
source carries the `_backup` suffix from the first step), and run:

```sql
WITH 'LogItemV2_backup' AS src, 'LogItemV3' AS dst
SELECT concat(
  'INSERT INTO ', dst, ' (`', arrayStringConcat(groupArray(name), '`, `'), '`)',
  ' SELECT ', arrayStringConcat(groupArray(selectExpr), ', '),
  ' FROM ', src,
  ' WHERE _partition_id = ''{PARTITION}''',
  ' ORDER BY ', (SELECT sorting_key FROM system.tables WHERE database = currentDatabase() AND name = dst), ', _id',
  ' SETTINGS max_execution_time = 0, max_partitions_per_insert_block = 0, insert_deduplication_token = ''v3copy:', dst, ':{PARTITION}'', deduplicate_blocks_in_dependent_materialized_views = 1'
) AS copy_sql
FROM (
  SELECT name,
    multiIf(name = 'primaryEntityId', 'serviceId', name = 'primaryEntityType', 'serviceType', name) AS srcName,
    if(srcName = name, concat('`', name, '`'), concat('`', srcName, '` AS `', name, '`')) AS selectExpr,
    position
  FROM system.columns
  WHERE database = currentDatabase() AND table = dst
    AND srcName IN (SELECT name FROM system.columns WHERE database = currentDatabase() AND table = src)
  ORDER BY position
);
```

The generated statement copies only the columns both tables share (new
columns take their defaults), renames `serviceId`/`serviceType` on the
fly, orders rows deterministically so a retry produces identical,
deduplicatable blocks, and lifts the execution-time and partition-count
limits that a statement this size needs.

#### Run it, one partition at a time

Take the generated statement and substitute `{PARTITION}` (it appears
twice — in the `WHERE` and in the token) with each partition id you
listed. Run the statements one at a time, then list, generate and run
again for each table pair.

> [!NOTE]
> If a source table did not exist on your installation, the first step
> skipped it, and listing its partitions fails with `UNKNOWN_TABLE` —
> simply skip the pair; there is no history of that type to copy.

If a statement fails partway, re-run the **same** statement promptly —
already-committed blocks deduplicate. If re-running much later, compare
row counts first ([Verify the copy](#verify-the-copy)).

#### Optional: copy the per-host metric rollups

Copied raw metric rows rebuild the service-level rollups automatically,
but not the **per-host** rollup (old rows have no host entity key). The
old rollup table you renamed in the first step is the only source for this
history; carry it forward by computing the new key from the hostname:

```sql
INSERT INTO MetricItemAggMV1mByHostV2 (projectId, name, hostEntityKey, bucketTime, valueSumState, valueCountState, valueMinState, valueMaxState, retentionDate)
SELECT
  projectId,
  name,
  substring(lower(hex(SHA256(concat(projectId, '|host|host.name=', lower(trimBoth(hostIdentifier)))))), 1, 16) AS hostEntityKey,
  bucketTime,
  valueSumState,
  valueCountState,
  valueMinState,
  valueMaxState,
  retentionDate
FROM MetricItemAggMV1mByHost_backup
ORDER BY projectId, name, hostIdentifier, bucketTime, _id
SETTINGS max_execution_time = 0, insert_deduplication_token = 'v3copy:MetricItemAggMV1mByHostV2:all';
```

The `ORDER BY` matters: it makes a re-run produce identical insert blocks
so the deduplication token can recognize them. Without it, a retry could
be silently skipped or double-counted. (Edge case: hostnames containing
`\`, `|`, or `=` — not legal RFC-1123 hostname characters — would compute
a different key than the application; ignore unless you know you have
such hosts.)

#### Verify the copy

Compare totals per table pair (the new table also contains post-upgrade
rows, so it should be greater than or equal to the old one):

```sql
SELECT
  (SELECT count() FROM LogItemV2_backup) AS old_rows,
  (SELECT count() FROM LogItemV3) AS new_rows;
```

#### Drop the backups

The renamed tables keep their retention TTL, so they drain and shrink by
themselves — but once you are satisfied with the copy, drop them to
reclaim the disk immediately:

```sql
DROP TABLE IF EXISTS LogItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MetricItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS SpanItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ExceptionItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ProfileItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ProfileSampleItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MonitorLogV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS AuditLogV1_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MetricItemAggMV1mByHost_backup SETTINGS max_table_size_to_drop = 0;
```

(`max_table_size_to_drop = 0` lifts the server's 50 GB drop protection
for that one statement.)
:::
:::

> [!TIP]
> As with every major upgrade, test in a staging environment first
> and confirm telemetry is flowing into the new tables before relying on
> the copy in production.

## Upgrading from OneUptime 9 → 10

No changes need manual action: follow [How to upgrade](#how-to-upgrade).

## Upgrading from OneUptime 8 → 9

The Helm chart no longer provisions a Kubernetes Ingress resource. OneUptime ships an ingress gateway container that already terminates TLS, manages status page domains, and routes traffic for the platform, so a cluster ingress controller is no longer necessary.

- Remove any `oneuptimeIngress` overrides from your custom `values.yaml` files before upgrading. Those keys are now ignored and will cause validation errors if left in place.
- Ensure `nginx.service.type` reflects how you want to expose the bundled ingress gateway (for example `LoadBalancer`, `NodePort`, or `ClusterIP` with an external load balancer).
- Verify any DNS records for status pages or primary hosts still point to the Service or load balancer that fronts the OneUptime ingress gateway.
- After the upgrade, confirm TLS certificates continue to renew via the embedded gateway and that status page domains resolve correctly.

## Upgrading from OneUptime 7 → 8

If you're running on Kubernetes, there are important breaking changes:

- We no longer use Bitnami charts for Postgres, Redis, and ClickHouse because of [Bitnami License Changes](https://github.com/bitnami/charts/issues/35164)
- These changes are not backward compatible. You must follow the new structure in the Helm chart `values.yaml`.
- Backup your data (Postgres, ClickHouse, and any persistent volumes) before upgrading.

> [!TIP]
> Test the upgrade in a staging environment first. Confirm your workloads are healthy and data is intact before upgrading production.

## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Install, back up and update a single-server instance.
- [Enterprise Edition](/docs/self-hosted/enterprise): The editions, the license and switching between them.
- [Sizing & Capacity Planning](/docs/installation/sizing): Plan resources before your install grows.
- [Self-Hosted Architecture](/docs/self-hosted/architecture): How the components fit together.
:::
