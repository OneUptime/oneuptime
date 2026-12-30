# Tests/Ops

Static / structural tests for the repo's operational configuration. They read
files off disk and parse them — they never start a container, so they run with
**no Docker, no Postgres and no ClickHouse**.

Run them from this directory:

```sh
cd Tests/Ops && npm test
```

The one exception is `validate-collector-configs.sh`, which is deliberately not
part of `npm test`: it runs the real collector binary over the agent configs and
therefore needs docker and helm. See its section below.

Two checks inside `npm test` use tools when they are there, and the "Ops Config
Test" workflow provides both:

- **gomplate.** `EnterpriseEditionBuild.test.js` checks its Dockerfile renderer
  against gomplate for every `Dockerfile.tpl`. Without gomplate on PATH the
  check is skipped with the reason logged, except when `CI` is set: then it
  fails, because a parity check must not pass by skipping. The workflow
  installs the release binary at the `GOMPLATE_VERSION` that
  `Scripts/Install/configure.sh` pins.
- **helm.** `KubernetesAgentOpenShiftAdmission.test.js` and
  `KubernetesAgentClusterName.test.js` render the `kubernetes-agent` chart,
  and `HelmEnvValuesQuoted.test.js` the `oneuptime` chart. Without helm on
  PATH their renders are skipped with the reason logged, except when `CI` is
  set: then they fail. GitHub's runners have helm.
- **git, jq and bash.** `TerraformProviderPublishedRelease.test.js` runs
  `Scripts/TerraformProvider/publish-terraform-provider.sh` end to end, as the
  release does, against a bare git repository on disk (git's
  `url.<base>.insteadOf` puts the provider's GitHub URLs on it), a stand-in
  `gh` that keeps GitHub's releases in a JSON file and runs jq for `--jq`, as
  gh does, stand-ins for GoReleaser, go, gpg and npm, and a stand-in of
  OneUptime's GitHub API on 127.0.0.1 for the release notes
  (`Utils/ProviderPublishWorld.js`). It reaches no network and takes ~20
  seconds. `TerraformProviderReleaseNotes.test.js` reads pages from git
  repositories it makes.
- **git.** `HomeBlogClone.test.js` runs `packages/Home/Scripts/CloneBlog.sh`,
  the Home image's blog clone, with the real git against git's own
  `http-backend` on 127.0.0.1 - a server that stalls a pack part-way, never
  answers, or drips it out - so it needs git (with its `git-http-backend`) and
  no network. It takes ~25 seconds: each stalled transfer waits out a
  shortened low speed check.
- **docker.** `RUN_ENTERPRISE_IMAGE_RUNTIME_TESTS=1` turns on the real-Docker
  check of what `COPY ./ee` ships through `.dockerignore` (it builds one tiny
  image from `public.ecr.aws/docker/library/node:26-alpine3.24`). With the
  variable set, a docker that does not answer `docker version` fails the test
  instead of skipping it. The workflow sets the variable on the jest step.
- **the npm registry, and docker.** `RUN_NPM_CLI_UPDATE_TESTS=1` turns on the
  real runs of `Scripts/Docker/UpdateNpmCli.js` in `UpdateNpmCli.test.js`:
  one against a vulnerable npm installed from the registry, one inside
  `node:26-alpine3.24` through the real `.dockerignore`. The workflow sets it
  on the jest step too.
- **docker, and the datastore images.** `RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1`
  turns on `ComposeDatabaseRuntime.test.js`, which starts PostgreSQL from
  `docker-compose.yml` for real (on a free port, in a project of its own that
  it removes with its volume), and `ComposeDatastorePasswordRuntime.test.js`,
  which does the same with its ClickHouse and Valkey (they publish no port),
  and `ClickhouseBackupRuntime.test.js`, which runs `backup.sh` and
  `restore.sh` against ClickHouse as `docker-compose.base.yml` runs it.
  The workflow sets it on the jest step, and the first suite checks that it
  does.
- **docker, the App image, and the datastore images.**
  `RUN_APP_IMAGE_RUNTIME_TESTS=1` with `APP_IMAGE_TAG=<tag>` turns on
  `AppImageRuntime.test.js`, which starts `oneuptime/app:<tag>` from
  `docker-compose.yml` with its PostgreSQL, ClickHouse and Valkey (a project of
  its own, removed with its volumes) and has it serve its frontends, the docs,
  the API reference, an install script and an API flow, and asks the running
  App over its inspector what it loaded: only JavaScript, no ts-node and no
  TypeScript (`Utils/LoadedModules.js`). The Build workflow's App job tags the
  Community image it built `oneuptime/app:ci-runtime` and runs it so, and the
  suite checks that it does.
- **docker, and the Runner image.** `RUN_RUNNER_IMAGE_RUNTIME_TESTS=1` with
  `RUNNER_IMAGE=<tag>` turns on `RunnerImageRuntime.test.js`, which starts
  the built Runner image against a stand-in OneUptime server, has it run a
  JavaScript and a Bash step, and asks it what it loaded, as the App suite
  does. The Build workflow's Runner job builds the image as
  `oneuptime-runner:ci` and runs it so, and the suite checks that it does.
  On a machine where others run Docker too, `OPS_RUNTIME_NAME_PREFIX` starts
  the names of what both suites create (default `oneuptime-ops` for the App's
  project, `oneuptime` for the Runner's container).
- **docker, openssl, node:26-alpine3.24, and the agent's image.**
  `RUN_AGENT_IMAGE_RUNTIME_TESTS=1` with `AGENT_IMAGE=<tag>` turns on
  `AgentImageRuntime.test.js`, which starts the built image as the Kubernetes
  agent's chart does, in a pod's world of its own (`Utils/AgentPodWorld.js`:
  a name server, the cluster's API and OneUptime, in one container without a
  network), has it send a pod's log and run a `kubectl` command, and looks for
  a shell and a C library in it. The Build workflow's agent job builds the
  image as `oneuptime-agent:ci` and runs it so, and the suite checks that it
  does. `OPS_RUNTIME_NAME_PREFIX` starts its names too (default `oneuptime`).
- **docker, and the browser runner's image.**
  `RUN_BROWSER_RUNNER_IMAGE_RUNTIME_TESTS=1` with `BROWSER_RUNNER_IMAGE=<tag>`
  turns on `BrowserRunnerImageRuntime.test.js`, and the Build workflow's
  browser runner job runs it on the image it built.
- **docker, and the images of `helm test` and the test server.**
  `RUN_TEST_IMAGES_RUNTIME_TESTS=1` with `TEST_IMAGE=<tag>` and
  `TEST_SERVER_IMAGE=<tag>` turns on `TestImagesRuntime.test.js`. The Build
  workflow's test server job builds both and runs it so, and the suite checks
  that it does.
- **docker, for the Node.js images' heap.** `NodeImageHeapLimit.test.js` runs
  every service's start script up to node under sh, bash and (where it is
  installed) BusyBox, against cgroup files it writes for each case. With
  `RUN_NODE_HEAP_CONTAINER_TESTS=1` it also runs the rule in
  `node:26-alpine3.24` containers with real `--memory` limits, in the host's
  cgroup namespace and with a cgroup v1 tree mounted; the workflow sets it on
  the jest step, and the suite checks that it does. `NODE_HEAP_IMAGES` (image
  references, space-separated) adds each built image's own start script, run
  with the image's shell and node, with and without a limit.
- **docker, openssl, the nginx image and node:26-alpine3.24, for npm start's
  status check.** `RUN_STATUS_CHECK_INGRESS_TESTS=1` turns on
  `StatusCheckIngress.test.js`, which renders the ingress template with its
  own `envsubst-on-templates.sh` under the nginx image the ingress image is
  built `FROM`, in front of a stand-in App, publishes it on `127.0.0.1`,
  `[::1]`, an address of the machine's own and a port alone, and runs
  `Tests/Scripts/status-check.sh` with the real curl against each (#10024):
  it must pass on every one, the check as it was before
  (`Fixtures/StatusCheckBefore10024`) must fail on one address, the
  doctor's after-start run must ask the same ingress under `localhost`, and
  a bundled probe's 2 MB report must reach the App at the address
  `FollowIngressPort` gives it. A second ingress renders it with
  `PROVISION_SSL=true` and a certificate for `HOST` made with openssl, its
  HTTPS published each of those ways (#10169): the check must ask for
  `HOST` over HTTPS there and pass, and fail, saying why, where nothing
  listens, where `STATUS_PAGE_HTTPS_PORT` names the plain-HTTP port, and at
  the first ingress's HTTPS, which serves none for `HOST`. Where Docker
  cannot publish on `[::1]`, it runs without that address and says so. The
  workflow sets the variable on the jest step, and the suite checks that it
  does. It removes the three containers and the network it creates.

or from the repo root:

```sh
node node_modules/jest/bin/jest.js --config Tests/Ops/jest.config.json --runInBand
```

There are no dependencies beyond what the repo root already installs (`jest`,
`js-yaml`). `Tests/Ops/package.json` sets `"type": "commonjs"` so these files
stay CommonJS inside the ESM repo root.

> **Known issue with the root install.** The root `node_modules` can end up with
> a hoisted `jest-environment-node`/`jest-mock` at one 30.x patch and
> `jest-runtime` at another, which makes _any_ jest run whose `rootDir` is
> inside this repo die with
> `TypeError: this._moduleMocker.clearMocksOnScope is not a function` before a
> single test executes. It is not specific to this suite — a one-line
> `expect(1).toBe(1)` fails the same way. If you hit it, either reinstall the
> root dependencies or run the suite with another consistent jest in the repo:
>
> ```sh
> node packages/Common/node_modules/jest/bin/jest.js \
>   --config Tests/Ops/jest.config.json --runInBand
> ```

## What is covered

### `ClickhouseSystemLogTtl.test.js`

ClickHouse's own system logs (`system.query_log`, `system.trace_log`, …) have
no TTL in the stock config, so they grow forever;
`system.processors_profile_log` reached 536 GiB on the hosted deployment before
it was disabled. Both the Helm path and
`Clickhouse/config.d/system-log-ttl.xml` (docker-compose) cap the ones OneUptime
reads (`query_log`, `text_log`, `part_log`, `asynchronous_insert_log`) at 6h and
remove `processors_profile_log` and the ones nothing reads (`trace_log`,
`metric_log`, `asynchronous_metric_log`, `error_log`, #12227). The suite also
keeps the profilers that only fed `trace_log` off on every path, checks that
the Altinity operator's `config.d` files, read in name order, end with those
tables removed, and that `compose.quickstart.yml` embeds the repository's
drop-ins element for element.

**The TTL keys off `event_time`, not `event_date`, and the tests pin that.**
Both files carried `event_date + INTERVAL 6 HOUR DELETE` for a long time.
`event_date` is a `Date`, so adding hours to it coerces to midnight of that day:
the expiry lands at 06:00 on the row's _own_ date, meaning a row written at
23:00 is born seventeen hours expired. That is not a 6 hour cap — in steady
state it discards nearly everything written after 06:00. `event_time` is the
`DateTime` column every one of these tables has, and
`event_time + INTERVAL 6 HOUR DELETE` is what actually retains six hours.
`the shared TTL really is 6 hours from a DateTime column in both files` fails on
the old expression, so it cannot come back.

The other important test here is the **lockstep cross-check**: the retention
settings are parsed out of _both_ `HelmChart/Public/oneuptime/values.yaml`
(`clickhouse.configuration`) and the compose drop-in, then compared table by
table. If someone changes one and not the other, the suite names the tables that
drifted. Divergence between the compose and Helm ClickHouse configs is what let
the 25.7-vs-26.7 aggregate-schema bug through, so it is worth a hard gate.

Because TTL is enforced by background merges (not a timer), and these tables
keep the stock monthly partitioning, 6h is the floor on what is retained rather
than a guarantee that everything older is already gone.

### `ClickhouseLoggerLevel.test.js`

The ClickHouse image logs at `trace`: every query, merge and Keeper step goes
to the server's log files and again into `system.text_log` - about 250 MB of
log text and over a million `text_log` rows an hour on a compose install with a
few dozen projects, and about a fifth of the server's CPU with the Probe
checking 700 monitors a minute. Helm runs it at `warning` on both of its paths
(the built-in StatefulSet's `clickhouse.configuration` and the Altinity
operator's `logger/level`); `Clickhouse/config.d/logger.xml` brings compose to
the same level. The suite holds the drop-in to being mounted where ClickHouse
reads it and to setting the logger level only, the three paths to one level,
and that level to still writing the warnings and errors the Admin Health page
reads from `system.text_log`.

### `ClickhouseShutdown.test.js`

When it stops, ClickHouse cancels the queries that run and then waits for their
connections, since 26.8 for 120 seconds. So each stop answered the insert of
telemetry that ran with an error, and OneUptime sent its rows again, which are
there twice where ClickHouse had stored them together with another server's.
And after 60 seconds Docker kills the container.
`Clickhouse/config.d/shutdown.xml` lets the queries end instead, for three
quarters of the container's `stop_grace_period`. The suite holds it, the
quickstart's copy and the overlays to that, and the chart's file to a name
before `custom.xml`, so that a value an operator sets there wins; what the chart
computes from its grace periods is in
`HelmChart/Public/oneuptime/tests/clickhouse-shutdown_test.yaml` (#22080).

### `BackupRestoreScripts.test.js`

`backup.sh` emits one custom-format (`--format=custom`) dump; `restore.sh` feeds
it to `pg_restore`. The tests pin the flags and, more importantly, assert
end-to-end that the dump `backup.sh` writes is the one `restore.sh` restores —
the coherence that was previously missing, when `backup.sh` wrote
`db-DD.sql`/`db-DD.tar` and the shipped restore default was `db-31.backup`.

Dumps are named for when they were made and the OneUptime that made them
(`db-2026-12-04T0215Z-v18.3.0.backup`, #12903), by
`Scripts/Install/BackupDumps.sh`, which both scripts source. The tests run its
retention (with `BACKUP_KEEP_DAYS=7` and a backup a day, 7 dumps after 10
days), the room check that refuses a run, and `restore.sh`'s choice of the
newest dump unless told which, with the scripts' `docker`, `df` and `node`
stubbed. Old `db-DD.backup` names still restore by name.

`restore.sh` restores into a new database and switches OneUptime to it
(#12896). With `docker` and `npm` stubbed, the tests run each step in order -
stop OneUptime, save the database as it is, restore into
`<name>_restore_<time>`, `npm run migrate` on it, rename both databases in one
statement, clear the cached permissions in Valkey
(`Scripts/Install/ClearPermissionCaches.sh`, against a stubbed `valkey-cli`),
`npm start` - and fail each step in turn: the step is named, the new database
dropped, OneUptime started again, and nothing renamed.

With `BACKUP_OFFSITE_DESTINATION` set, `backup.sh` copies each good dump off
the server (#12899, `Scripts/Install/BackupOffsite.sh`), with rclone in a
container. With `docker` stubbed by an rclone that copies into a local folder,
the tests run each destination's settings (S3 with keys, an instance role or
an S3-compatible endpoint; SFTP with a key and `known_hosts`, mounted
read-only; a folder, written as the user that backs up), the size check, the
deletion of old copies there (never the one just made, nor a file `backup.sh`
did not name), `config.env` encrypted by OpenSSL and read back with the
command the run prints (when `openssl` is on PATH), and a copy that fails:
the run ends with an error, and
OneUptime is told the backup succeeded and its copy failed. No key or
passphrase is on a command line, or in what the scripts print.
`BackupOffsite.sh --test`, which `npm run doctor` runs
(`Scripts/Install/BackupOffsiteCheck.js`, tested in
`BackupOffsiteCheck.test.js`), is run the same way.

ClickHouse's part (`Scripts/Install/BackupClickhouse.sh`) runs against a
stand-in `clickhouse-client` that records each statement and the password it
was given. `--with-clickhouse` exports each table that holds rows once - no
Distributed table, view or Security Events vault (#12901, #12909) - deletes
an export that fails half way, and is refused when the folder has no room
for it. `restore.sh --with-clickhouse` restores into
`<database>_restore_<time>`, drops the live database's materialized views,
sets it aside as `<database>_old_<time>` and switches, before `npm run
migrate`; each step that fails, before or after the switch, leaves
ClickHouse's database as it was, or says how to put it back. Security
Events' vaults are listed in both the script and `AnalyticsTableName.ts`, and
a test fails when the two lists differ. The native backup
(`--clickhouse-native-backup`, #12902) goes to `clickhouse-client` on its
standard input, runs in the background and is followed in `system.backups`;
an S3 destination's keys are on no command line and hidden in what ClickHouse
answers; the record beside the dump says where it went, and
`restore.sh --clickhouse-native-restore` restores it beside ClickHouse's
database, then switches, as it restores an export.

The scripts and the library are also checked with `bash -n`, and with
`shellcheck` when it is on PATH (skipped, not failed, when it is not).

### `RestoreRuntime.test.js`

`restore.sh` against a real PostgreSQL (`RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1`,
in a throwaway `postgres:15` container). `backup.sh` dumps a database of
"release N"; "release N+1" adds a table with foreign keys to it and the data
changes; `restore.sh` must give back exactly what was dumped - rows,
constraints, indexes and sequences - with N+1's table made again, empty, by
N+1's migration, and keep the database it replaced, untouched, as
`<name>_old_<time>`. A dump cut short, a migration that fails, a user that
may not create databases and one that may not rename the database (it does
not own it) each leave the database as it was. Docker Compose's
part (stopping and starting OneUptime, `npm run migrate` in the app's image,
Valkey) is stubbed; the stubbed migration runs N+1's SQL on the database
`restore.sh` names.

### `ClickhouseBackupRuntime.test.js`

`backup.sh --with-clickhouse` and `restore.sh --with-clickhouse` against a
real ClickHouse (`RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1`), run as
`docker-compose.base.yml` runs it - its image, environment and drop-ins - with
a throwaway `postgres:15` beside it (#12901, #12909). ClickHouse holds
OneUptime's kind of schema: Local tables under Distributed tables, two
aggregates fed by materialized views, 250 days of rows (a partition each),
and Security Events' vaults. The export holds the four tables that hold rows,
nothing else; after the data changes, the restore gives back exactly what was
backed up - `count()` of every Local table, `countMerge` and `sumMerge` of
every aggregate - with each view once, the Distributed tables made again and
the vaults empty, and keeps the database it replaced as `oneuptime_old_<time>`.
After ClickHouse restarts, a new row is counted once. A restore whose
migration fails leaves ClickHouse's database as it was. `docker compose exec
... clickhouse` runs in the ClickHouse container; the stubbed `npm run
migrate` makes the Distributed tables, views and vaults. ClickHouse's password
is never on a command line. `backup.sh
--clickhouse-native-backup=File('clickhouse-{BACKUP}/')`, in ClickHouse's own
volume, and `restore.sh --clickhouse-native-restore` give back the same, and a
native backup to S3 that ClickHouse cannot make says why with no key in its
output or on a command line (#12902).

### `ComposeDataStorePorts.test.js`

Every port a compose file in the repository publishes for a datastore
(PostgreSQL, ClickHouse, Valkey or Redis, and any other database image, found
by service name, by the service it extends or by image) is published on
`127.0.0.1`. Docker publishes a port that names no address on every interface,
IPv4 and IPv6, and past a host firewall such as `ufw`; a datastore port is for
tools on the server itself. The production stack publishes nothing beyond the
server but its ingress, no datastore runs on the host's network, and
`restore.sh` reaches the loopback-published port (its `host.docker.internal`
is `127.0.0.1`). With docker's compose plugin on PATH (no daemon needed), the
same is checked on what `docker compose config` renders.

### `ComposeDatabaseRuntime.test.js`

The same, for real (`RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1`): PostgreSQL started
from `docker-compose.yml` answers on `127.0.0.1` and on no other address of the
machine, IPv6 included (Docker's own `docker port` says the same), and the
client containers `backup.sh` and `restore.sh` run reach it. `npm start`'s
first step (`Scripts/Install/GenerateDatabasePassword.js`) asks this Docker
whether the bundled database exists, gives a placeholder `DATABASE_PASSWORD` a
random value while it does not, and PostgreSQL is created with that value;
once the database exists, `config.env` is left alone. With no PostgreSQL
volume and an image no registry has, it still gives `DATABASE_PASSWORD` and
`ENCRYPTION_SECRET` random values, from Docker's answer that the volume does
not exist, and creates nothing (#12850). The Docker Compose
guide's "Change the database password" block is run as written, pasted whole:
while PostgreSQL is not running it changes nothing, and while it runs it
changes the password in PostgreSQL and in `config.env`. Its
`docker-compose.override.yml` example is applied. PostgreSQL's health check
passes and leaves no error in its log, with the names `config.example.env`
ships and with a role and database of an operator's own.

### `ComposePostgresHealthcheck.test.js`

The command Docker runs as PostgreSQL's health check, through a real shell with
a stand-in `pg_isready`, which needs no database: it names the role and database
the container created, read from the container's environment when it runs, and
connects over TCP, so it passes only once the server other containers connect
to is up. A check that names neither leaves `FATAL: role "root" does not exist`
in the log every ten seconds. Every other probe of a PostgreSQL this repository
starts is held to naming its role too.

### `ComposeMigrationsRunOnce.test.js`

One process applies a Docker Compose install's schema migrations: the App.
`PostgresAppInstance.connect()` applies the pending ones unless
`RUN_DATABASE_MIGRATIONS_ON_BOOT` is `"false"`, and the ingress's Node sidecar
connected to PostgreSQL too, so on a first boot the two migrated the same
database at once, with deadlocks and "already exists" failures only the
retries got past (#8417). The sidecar is Rust now
(`rust/bins/oneuptime-ingress`) and applies no migration. The suite holds the
packages whose entry connects to PostgreSQL to the App. With docker's compose
plugin on PATH (no daemon needed; with `RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1`
it fails rather than skips without one), it renders the stacks of `npm start`,
`npm run dev` and CI's e2e jobs: the App applies the migrations.

### `ComposeDatastorePasswordRuntime.test.js`

The ClickHouse and Valkey `docker-compose.yml` runs, for real
(`RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1`), through what an upgraded install goes
through: both started with the `config.example.env` placeholders and a row
written to ClickHouse, then `Scripts/Install/ReplacePlaceholderSecrets.js` run
on that `config.env`, then both started again as `npm start` goes on to do.
They are recreated, sign in with the new random passwords and refuse the
placeholders, ClickHouse still holds the row, neither publishes a port, and a
further start changes nothing.

### `GenerateDatabasePassword.test.js`

Every branch of `Scripts/Install/GenerateDatabasePassword.js` with Docker
stubbed: what counts as a shipped value, which line of `config.env` changes and
which never do, what it decides for a new install, an existing database, an
external database or a check that cannot tell. It asks Docker whether the
database's volume exists before it runs a container, so a new install whose
server cannot pull the PostgreSQL image still gets random values. When it
cannot tell and a placeholder is left, it stops `npm start` before
`docker compose up` unless `ONEUPTIME_ALLOW_PLACEHOLDER_SECRETS` is true;
otherwise it never stops it (#12850). npm itself runs the root `start` script
in a throwaway copy, with a recording `docker` on PATH: the step runs before
`docker compose up` with `ignore-scripts` on or off, which a `prestart` hook
would not, and a stop leaves Compose unstarted.

### `CheckIngressPorts.test.js`

`Scripts/Install/CheckIngressPorts.js`, a step of `npm start` before
`docker compose up`. With `TRUSTED_PROXY_HOPS` counting a proxy (2 or more),
OneUptime reads each visitor's address from what that proxy writes, which
holds only while the proxy is the one way in. An install whose ingress was
moved off ports 80 and 443 for a proxy on the same server but is still
published on every address (`ONEUPTIME_HTTP_PORT=8080`, as the Docker Compose
guide had it before) is warned, with the `127.0.0.1:` values that publish it on
the loopback address. The guide's own blocks, read from the page, a port
written with an address, ports 80 and 443 and a hop count of 1 say nothing,
and the step never stops `npm start`; npm itself runs the start script in a
throwaway copy to show the warning comes before Compose starts.

### `PointCnameRecordsAtHost.test.js`

`Scripts/Install/PointCnameRecordsAtHost.js`, a step of `npm start` before
`docker compose up`. `STATUS_PAGE_CNAME_RECORD` and `DASHBOARD_CNAME_RECORD`,
the address a project's custom domain is told to point its CNAME record at,
ship as `oneuptime.yourcompany.com` (#12849). While either holds it and `HOST`
is a domain name, the step sets it to `HOST`'s name without the port and says
so; an IP address or `localhost` leaves both, a value of the operator's own is
never changed, nor any other line, and a second run changes nothing. npm
itself runs the start script in a throwaway copy to show Compose is given the
new values. The installer's own change is in `HomeInstallScript.test.js`, and
the app's reading of the placeholder in `packages/Common`
(`Tests/Types/CustomDomain/CnameRecordTarget.test.ts`).

### `MissingValkey.test.js`

`Scripts/Install/MissingValkey.js`, a step of `npm start` before
`docker compose up`. A `config.env` from before 19.0.0 names the bundled
Valkey, which Compose no longer starts by itself, so on a new server OneUptime
waited for it and never started (#17210). With the `config.env` of 12.0.0 and
of 18.7.6 and no container, the step empties the setting and says so; where
`config.env` keeps the setting on purpose, or a tier on another server shares
that Valkey, it adds the `ha` profile, which starts it. With a Valkey that
runs, or one of the operator's own, nothing changes. Where Compose is
installed, it renders the compose files with the settings before and after.

### `CheckConnectionPooler.test.js`

`Scripts/Install/CheckConnectionPooler.js`, a step of `npm start` before
anything stops. The Rust server cannot start behind a connection pooler that
does not keep prepared statements, where the Node.js release before it ran
(#17259), nor while it refuses the certificate of PostgreSQL, Valkey or
ClickHouse (#17370). With a PostgreSQL that is not Compose's own, or TLS to one
of the three, and while OneUptime runs, a one-off container of the new app
image asks, and the step stops `npm start` when that is the answer; any other
answer is passed over.

### `WaitForNodeQueues.test.js`

`Scripts/Install/WaitForNodeQueues.js`, a step of `npm start` before anything is
stopped. The releases written in Node.js keep their jobs in Valkey, and a job
still queued when an update stopped them was lost (#16933). While such a
release runs, the step asks it for its queues, in its own container
(`Scripts/Install/NodeQueuesInAppContainer.js`), waits up to two minutes for
them to empty, names those that are not and what becomes of their jobs, and at a
terminal asks before it leaves any behind. A schedule's next run and a workflow
that sleeps are not waited for, and with this release or none in the container
nothing is said. Docker is faked; the script for the container runs for real,
with a fake of that release's modules.

### `StopTurnedOffServices.test.js`

`Scripts/Install/StopTurnedOffServices.js`, a step of `npm start` before
`docker compose up`. The low-RAM overlay turns the global Runner off by putting
its service under a profile nothing turns on, and `docker compose up
--remove-orphans` left the container of a server that ran the full stack
running, with the memory the overlay frees (#13069). With a faked Docker, the
step stops, then removes, each container of this project whose service Compose
no longer starts, and says so; with the full stack, or when Docker does not
answer, nothing is stopped and nothing said, and a stop or removal Docker
refuses is said with its reason. The bundled Valkey's container goes last, once
OneUptime has started without it and answers that it has taken over what that
Valkey held; until then, or without an answer, it stays, and `npm start` says
why (#18704). Where Compose is installed, it renders the
compose files to show the overlay leaves out the `global-runner` service and
its profile brings it back.

### `ComposeVisitorAddresses.test.js`

The compose files keep OneUptime's network exactly as installs created it
(a driver and nothing else), so an upgrade never recreates it; IPv6 for it is
the operator's `docker-compose.override.yml`, which `npm start` and
`npm run update` read because they name no compose file. With docker's
compose plugin on PATH, the Docker Compose guide's override is merged with
copies of the shipped files the way `npm start` reads them: IPv6 on for the
one network every service off the host network joins, no service changed.
The guide's `127.0.0.1:` port form publishes the ingress on the loopback
address only.

### `ComposeIngressPorts.test.js`

An empty or unset `ONEUPTIME_HTTP_PORT` or `STATUS_PAGE_HTTPS_PORT` is
published on its default port, 80 or 443 (`${ONEUPTIME_HTTP_PORT:-80}`), the
port npm start's status check, the doctor, backup.sh's report and the bundled
probes look for the ingress on (#10170): before the default, Docker published
it on a port it picked. The defaults are config.example.env's, and Compose
warns of nothing for a config.env without the settings. With docker's compose
plugin on PATH, every form Preflight stops on (an address with no port after
it, port 0) is held to what Compose renders, a port left to Docker, and every
other form to a port of its own.

### `ComposeQuickstartParity.test.js`

`compose.quickstart.yml` runs the full install's settings (#12838). Its app,
ingress, probe-1 and global-runner take theirs from a block
`Scripts/Install/GenerateQuickstart.js` writes from `docker-compose.base.yml`,
each with the default `config.example.env` gives it, never a public
placeholder; the script's pure parts are tested on their own. With docker's
compose plugin on PATH, the committed file is what the script writes, and the
two stacks are rendered: with nothing set, and with every setting those
services read given a value of its own (in `.env` beside the quickstart, in
config.env for the full install), each setting is the full install's, but for
the few the test's allowlist names and explains, such as the secrets the
quickstart's services read from its volumes. `GLOBAL_EMAIL_*` in `.env`, a
password with `$` and `#` in single quotes among them, reach the app. probe-1
drops every capability the full install's drops, sets no new privileges, keeps
Chromium's sandbox, and reads `compose.quickstart.seccomp.json`, a copy of the
probe's seccomp profile byte for byte, which init-secrets names too, so a
folder without it stops the start before any container is replaced.

### `ComposeQuickstartBackupDocs.test.js`

The Docker Compose guide's "Back up the quickstart" and "Restore the
quickstart" (#12839) hold to `compose.quickstart.yml`. The backup dumps the
database as the user and database PostgreSQL was created with, and copies both
volumes init-secrets writes the keys to, `ENCRYPTION_SECRET` and the probe's
key among them. The restore puts them back before PostgreSQL is created, which
takes its password from them, init-secrets keeps a key that is there, and the
restore waits for PostgreSQL on 127.0.0.1 as its health check does. The file's
header links the steps, and the update downloads both files.

### `MergeEnvTemplateNames.test.js`

`npm run update`'s merge reads a setting's name as `WithConfig.sh` hands it to
Compose: `HOST = x`, `  HOST=x` and `export HOST=x` are HOST, so the
template's `HOST=localhost` is no longer appended after them, where it won.
Run through the real loader, Compose gets the install's own value before and
after the merge, and the merge and readSettings agree on every line.

### `ReadmeQuickStart.test.js`

The README and its 16 translations show only the one-line Docker Compose
installer and link to the Self-Hosting and Docker Compose guides for manual
setup. The suite also holds `npm start` to its secret-generation and
status-check pipeline and runs `cp config.example.env config.env` followed by
`npm start`'s secret steps for real on `config.example.env`, leaving no
placeholder.

### `ReadmeFacts.test.js`

What the README and its 16 translations say, held to what makes it true.
Every translation keeps the English layout line for line and links the docs
in its own language; every link is https, `mailto:` or a repository path that
exists; the logo and product screenshot have dark-mode versions and the
language switcher never splits a name or starts a line with its dot; each
intro is the docs' Getting Started paragraph in its language; Docker Compose
offers the one-line installer, states the minimum memory from the Docker
Compose guide and links the guides for manual setup; the Helm commands match
the chart and its README, with `host` explained before the commands; the
Slack, support, sales and sign-up addresses are the product's; the License
section names the editions as the editions list does; Persian keeps the
punctuation of an English phrase on its side with a left-to-right mark; and
no README carries an emoji.

### `ContainerAgentLogSeverity.test.js`

Container runtimes record no severity on a log line, only the stream it was
written to, so `DockerAgent`, `PodmanAgent`, `DockerSwarmAgent` and the
Kubernetes agent's DaemonSet derive one in their collector config. They carry
one chain of stanza operators: a router that hands each line to the **first**
reader that knows where its format keeps the level, then a severity parser.

1. **`parse-klog-severity`** — klog and glog put the level in the first letter,
   glued to the date: `I1123 19:09:25.286486 1 solver.go:104] …`.
2. **`add-exception-severity`** — what a runtime prints for an exception names
   no level but is an error: `Traceback (most recent call last):`,
   `Exception in thread …`, `Caused by: …`, `Unhandled exception.`,
   `thread 'main' panicked at …`, a line that starts with an exception's class.
3. **`add-warning-severity`** — Python's warnings module and Node's process
   warnings name a category: `/app/x.py:3: DeprecationWarning: …`.
4. **`parse-numeric-severity`** — pino and bunyan write the level as a number
   among the top-level fields: `{"level":30,…}`.
5. **The formats that keep the level in a place of their own** (issue
   #11226), each read there and nowhere else, so a word that is a level only
   in its own format (`System`, `Fine`, a `#`) is read in no other line:
   MongoDB's `"s"` (`parse-mongodb-severity`), CloudNativePG's wrapped
   PostgreSQL record, whose `error_severity` wins over the wrapper's `level`
   (`parse-cnpg-severity`), Serilog's compact JSON `@l`
   (`parse-clef-severity`, and `add-clef-information` for the Information it
   writes no `@l` for), Redis's and Valkey's symbol, NestJS's ConsoleLogger,
   logrus with colours, MySQL 8's `[System]`, java.util.logging's `FINEST` to
   `CONFIG`, Sidekiq 7, PHP's error log and Gitea's `[I]`.
6. **`parse-severity-from-body`** — a level word, believed only where a level
   sits. First in the line's **preamble** (punctuation, digits, word tokens
   that end on a structural delimiter, colour codes, and a time at the very
   start, read with its letters: RFC 3339's `T` and `Z`, a zone such as `UTC`
   or `GMT`, ctime's day and month, zerolog's `3:04PM`). Prose is not
   preamble: `Connection error, retrying` stops at `Connection `. Then, in
   **`parse-severity-field`**, as the value of a **level field** (`level`,
   `lvl`, `severity`, `levelname`, `level_name`, `log.level`, hclog's
   `@level`, Serilog's `@l`, …), the first in the line. The preamble is read
   first, so it beats a level field further along the line.
7. **`parse-slog-severity`** — Go's log/slog between its four names,
   `level=ERROR+4`, at its level plus 9 as OpenTelemetry's slog bridge numbers
   it; after the general read, so a line that one reads keeps that level.
8. **`add-fallback-severity`** — a line nothing read, on stdout: INFO.

Readers 1 to 5 are the router's routes, each anchored at the line's start or
at its format's own field, so the router tests them cheaply. The readers of 6
and 7 search the whole line, so no route tests them (issue #12463): the
router's default hands a line to `parse-severity-from-body`, whose pattern
matches every line and leaves `severity_text` empty where it finds no level,
and a router after each of the three (`severity-preamble-read`,
`severity-field-read`, `severity-slog-read`) sends a line it read to the
severity parser and the rest on. Each reads a line once, where a route's test
and then its parser read it twice.

A line nothing read on **stderr** has no severity at all
(`severity-slog-read`'s default, `remove-unread-severity`, takes away the
empty text the readers left and ends the chain at `severity-unspecified`).
stderr carries every level of a program's diagnostics
(klog, zap's production config, logrus, hclog, Python's logging and PostgreSQL
write everything there), so it says nothing about a line's level. It used to be
ERROR, which is issue #10972: hclog behind a time ending in `Z`, hclog's JSON
`@level`, klog's letter and PostgreSQL's `LOG` were all unread, so those
programs' INFO and WARN lines were stored as Errors and
`filters.logs.minSeverity: ERROR` kept them — while the same misses on stdout
stored Spring Boot 3's, pino's, .NET's and Traefik's errors as Information, and
the filter dropped them.

The chain is YAML duplicated in four configs, and nothing compiles it; `otelcol
validate` only proves each operator is well-formed. So the suite holds it to:

- **Structure.** Every operator, in order; the router's routes in their order,
  with `parse-severity-from-body` as the default; each whole-line reader's
  pattern matching every line, and the router after it sending what it read to
  the severity parser and the rest to the next reader; the stdout route as the
  only one that reads the stream; every reader converging on the severity
  parser, the cleanup and then the noop. No operator computes a level from the
  stream.
- **Escaping.** A route's regex lives inside an expr-lang string literal
  (`\\s`), its parser's in a bare YAML scalar (`\s`). The suite decodes the
  route's the way expr-lang does — strictly, since `\s` in a Go string literal
  is a config the collector refuses — and asserts the two are identical.
- **Coverage.** Every text a parser can capture (the body reader's keywords,
  klog's four letters, pino's six numbers) and every level an `add` writes
  resolves to a real OTel severity number, and survives OneUptime's ingest as a
  real `LogSeverity`: stanza's built-in preset knows trace/debug/info/warn/
  warning/error/err/fatal and nothing else, and an unmapped text leaves the
  record **Unspecified** rather than erroring.
- **Behaviour.** The corpus in `Utils/LogSeverityCorpus.js` — 311 log lines:
  162 captured from the programs themselves (Vault, the collector,
  kube-state-metrics, PostgreSQL, Prometheus, nginx, Python, Node, Logback,
  java.util.logging, and for #11226 and #11228 MongoDB, Redis, NestJS, logrus,
  slog, zerolog, MySQL 8.4, Sidekiq 7 and 8, PHP, Gitea, Serilog and
  CloudNativePG in a kind cluster), the rest in their documented layouts, this
  suite's corpus from before #10972 among them — goes through each
  config's own operators the way stanza runs them (`classify` in
  `Utils/StanzaSeverity.js`), and each line must be read by the reader the
  corpus names and stored at its level. Prose that merely mentions a level word
  must reach the stream's answer instead.
- **Regression.** Each case's `before` is checked against the chain as it
  shipped in 17.0.0, so each case that changed is a demonstrated regression,
  and the unanchored keyword scan's old mistakes (escalation of prose,
  inversion of logfmt, the PSR-3 levels above CRITICAL) stay fixed.
- **Cost.** The Kubernetes API-mode tailer runs the same patterns through
  JavaScript's backtracking engine, where a pattern linear in RE2 can be
  quadratic or exponential. Every reader must stay cheap on thirty-odd
  pathological shapes at a size where a quadratic one takes seconds.
- **Lockstep.** The four configs carry one identical chain.
- **Expansion.** No pattern holds a `$` followed by a name: collector 0.96.0,
  which `--reuse-values` keeps, still expands a bare `$NAME` as an
  environment variable, so MongoDB's `\$date` read nothing there. A literal
  dollar is `[$]`.

`agent-log-severity-behaviour.sh` runs the same corpus through the real
collector, on each agent and on the chart at the collector it pins and at
`0.96.0`, with and without `filters.logs.minSeverity=ERROR`, and once more
with the documented `logs.extraOperators` example set (through the chart, and
through the container agents' `ONEUPTIME_LOG_OPERATOR_<n>` variables): the
in-house lines it reads (`Utils/ExtraLogOperatorExamples.js`) must leave at
the levels it names, beside the whole corpus as it leaves without it.

### `AgentLogOperators.test.js`

Log operators of your own (issue #11225), for a log format the agents do not
read. The container agents take five, `ONEUPTIME_LOG_OPERATOR_1` to `_5`, each
one collector operator as JSON: in each config, five slots in order, after the
line is put back together and its stream read and right before the severity
router, each a `noop` when unset and quoted so YAML keeps the fallback whole;
in each Compose file, the five named without a value (an empty one would stop
the collector), and a config check, the collector's own `validate` over the
same config and settings, which the agent waits on. For the Kubernetes agent's
`logs.extraOperators`, the chart's check (`kubernetes-agent.validateExtraLogOperators`)
is held to the agent's own config: the ids it keeps are the pod log
receiver's, the types of the agent's operators without an id are the ones it
knows, its types are the schema's enum, the types newer than `0.96.0` are
the ones it refuses there, the operators render right after the pod's uid
is moved and before the severity router, the check runs in a template
nothing else includes, and the example in `values.yaml` is the one the
chart's suite renders. In the JavaScript model of each chain
(`Utils/StanzaSeverity.js`), the example's in-house lines are read by no
reader of the agent's own, and with the example's operators run first each
leaves at the level it names.

The chart's helm-unittest suite, `tests/extra-log-operators_test.yaml`, holds
what the chart renders and every refusal by its whole message, the schema's
too (`HelmUnittestAssertions.test.js` holds every chart suite to that).
`validate-collector-configs.sh` holds those verdicts to the collector's own.

### `LogSeverityOneTable.test.js`

A level word is turned into a stored severity in more than one place, and the
same word must land on the same severity in all of them (issue #11228: the
agents stored `critical` as an Error and `alert` and `panic` as Fatal, while
OneUptime's ingest did the opposite). The table is `LOG_SEVERITY_NUMBER_BY_TEXT`
in `packages/Common/Types/Log/LogSeverity.ts`, loaded as the module it is
(`loadCommonModule` in `Utils/AgentLogSeverityConfigs.js`), and the suite
holds every copy to it, number for number:

- the four configs' `severity-parser`: every alias of its mapping block, and
  every text its readers lift;
- the API-mode tailer's `severityTextToNumber`, which must also number exactly
  the texts the DaemonSet's readers lift;
- syslog's eight severities by number, through their RFC 5424 keywords:
  OneUptime's syslog ingest (`SyslogSeverity.ts`) and the host collector's
  journald priority mapping;
- CloudWatch Logs' first-word and RDS database reads.

A text that is no word a sender writes in a level field, only a mark in one
format's own position (klog's letter, pino's number, PostgreSQL's `LOG` in
capitals), is a reader token, listed with the number it names; the chain may
map nothing else the table does not know. Vendor vocabularies whose meaning
the vendor defines (Datadog's statuses, Google Cloud Logging's severities) are
read as the vendor says and are not held here. A last block keeps the copies
as they were before #11228 and shows the words they disagreed on.

### `validate-collector-configs.sh`

Not part of `npm test`, because it needs docker and helm. It runs
`otelcol validate` from the pinned `otel/opentelemetry-collector-contrib:0.167.0`
image over the Docker, Podman, Docker Swarm and VMware agent configs, over the
Storage Array Agent's three configs (as shipped, and again with their
commented-out syslog receivers and `logs` pipeline uncommented — and it checks
that an empty `STORAGE_ARRAY_NAME` stops the collector), over the XCP-ng
Agent's config (as `install.sh` writes its settings for https, a lab's http,
an IPv6 Xen Orchestra and a certificate checked against another name, and with
a secret and a name YAML would read as a list and a map; it checks that no
component is named by a deprecated alias), over the Database
Agent's per-receiver configs (as shipped, and again with every optional metric
their comments list switched on), and over both collector ConfigMaps rendered
out of the `kubernetes-agent` chart, on its default values and on its OpenShift
presets. It validates the default two once more on
`0.96.0`, the collector the chart pinned before, rendered for that tag:
`helm upgrade --reuse-values` keeps a release's old `image.tag`, so the chart's
configs have to start there too (0.96.0's `k8sobjects` receiver asks an API
server for its resources while it is built, so the Deployment config goes
without it on that run). It also starts the collector on each Kubernetes agent
config rendered for the pinned image, until it says it is ready or gives up on
a receiver that needs a cluster, and fails if it logged `alias is deprecated`
for any component: the chart names every renamed component by its new type
there (`kubernetes-agent.componentType`, #9930), since a release that drops an
alias refuses the config, and `validate` builds the components without logging
the warning.

That is not a YAML check. `validate` constructs every component and builds the
stanza operator graph for real, which compiles the RE2 regexes and the expr-lang
expressions — the Go-side class of error the jest suite structurally cannot see:
a malformed regex, an `output`/`default` naming an operator that does not exist,
or an expr string one backslash short. It runs on every PR from the
"Ops Config Test" workflow.

For the Kubernetes agent's `logs.extraOperators` (issue #11225) it also runs
`Utils/extra-log-operators-agreement.js`: a table of operators, each with the
chart's verdict (it renders them, or refuses them with a message that
matches) and the collector's `validate` verdict on the same operators in a
receiver of their own, written down, so that the chart refuses at install
time what would stop the collector, and refuses on its own only what it says
why (a level the agent would overwrite, a router that would drop lines). It
validates the agent's config with operators of every type the chart takes in
it, on the pinned collector and, with the types it has, on `0.96.0`; shows,
by renaming one of them in that config, that an id the chart keeps (one of
the agent's, or `move`, the name the collector gives the agent's first move)
is a duplicate the collector refuses and that `move1` is not; and checks
the messages of what `values.schema.json` refuses, which helm-unittest cannot
read.

```sh
cd Tests/Ops && npm run validate-collector-configs
```

### `DatabaseAgentConfigs.test.js`

The Database Agent (`agents/DatabaseAgent`) is config-only: a stock collector
image plus one config per receiver
(`configs/{postgresql,mysql,redis,mongodb,sqlserver,oracledb,elasticsearch,memcached}.yaml`;
a fork such as MariaDB or Valkey runs its family's config). OneUptime registers
a database from what those configs stamp, so their shape is pinned, per
config:

- the `resource` processor upserts `db.system.name` (from `DATABASE_SYSTEM`,
  so a fork reports itself), `server.address`,
  `server.port` (unquoted, so it stays an integer), `oneuptime.database.agent:
"true"` and `oneuptime.agent.version` (equal to the compose image pin), and
  deletes `service.name`; it stamps no `k8s.*` / `host.*` / `os.*` /
  `container.*` / `cloud.*` attribute — ingest reads `k8s.cluster.name` as the
  Kubernetes agent's heartbeat — and the SQL Server and Oracle receivers' own
  `host.name` is switched off;
- `oneuptime.database.server.id` is set by a transform and deleted again when
  `DATABASE_SERVER_ID` is blank, on metrics and logs, and never by the
  resource processor (which refuses an empty value);
- no `resourcedetection` processor, one receiver instance per pipeline, the
  processor order `memory_limiter → resource → transform → batch` (the `logs`
  pipeline adds `transform/query_event_body` before `batch`), and a
  single `otlphttp` exporter to `${env:ONEUPTIME_URL}/otlp` with the
  ingestion-key header;
- where the receiver emits query samples and top queries (PostgreSQL, MySQL,
  MongoDB, SQL Server, Oracle), `transform/query_event_body` copies
  `db.query.text` into the empty log body — otherwise the Logs tab shows `{}`
  as every event's message — and leaves a body that is already there alone;
- TLS flags and event toggles stay unquoted (booleans), query events exist only
  where the receiver has them, and Redis / MongoDB turn on the receiver's own
  `server.address` / `server.port`;
- every `${env:...}` is passed by `docker-compose.yml`, `install.sh` reuses and
  writes exactly the compose variables, accepts only engines that have a
  config, and shares its host classifiers and its engine → config table with
  `troubleshoot.sh`; the systemd unit runs the directory `install.sh` installs
  to.

### `DatabaseAgentScripts.test.js`

Runs the Database Agent's `install.sh` and `troubleshoot.sh` for real in a
scratch directory, with `docker` and `curl` replaced by recording stubs (no
daemon or network needed). It pins what they do with a user's values: the
login reaches the container with every `$` doubled (the collector expands
`$$` and `${...}` once more — measured against 0.161.0 and a live database),
a re-run neither re-escapes nor loses it, an `.env` from an older script is read
as typed, the first `docker compose up` runs from `.env` alone, an edited
compose file or config is kept as `<file>.bak.<timestamp>` on a re-run, a
re-run recreates the container on the config it just downloaded (Compose does
not compare a bind-mounted file's content, so it needs `--force-recreate`, and
so does every `compose up` the script advises), forks run their family's
config under their own name; and that the diagnostic reads
only a log line's `error` field, reports a failed EXPLAIN as a warning rather
than a missing grant, and hands the ingestion key to a digest-pinned curl image
on stdin, never on a command line.

### `StorageArrayAgentConfigs.test.js`

The Storage Array Agent (`agents/StorageArrayAgent`) is config-only: a stock
collector image plus one config per way of reading an array — a FlashArray's
native OpenMetrics endpoint (`otel-collector-config.yaml`), Pure's FlashArray
exporter for an older Purity//FA, and Pure's FlashBlade exporter. OneUptime
registers and inventories an array from what these configs stamp and how they
scrape, so their shape is pinned, per config:

- the scrape jobs, their endpoints and intervals (FlashArray: array 60s;
  volumes, hosts, pods 2m; directories 30m — FlashBlade: array 60s; file
  systems and object store 5m), each `scrape_timeout` within its interval, and
  every job's `scrape_endpoint` label, which ingest
  (`StorageArraySnapshotScan`) reads to know a batch is a complete list;
- how each reaches the array: `https` with `namespace=purefa` and the
  unquoted TLS switch for the native endpoint, the exporter service with
  `endpoint=<array>` for the others, the read-only API token as a Bearer token
  in all of them;
- only the volumes and hosts jobs drop the latency breakdown dimensions;
- the `resource` processor upserts `storage.array.name`, `storage.system`
  and `oneuptime.agent.version` (equal to the compose image pin) and deletes
  `service.name` / `service.instance.id`; the `batch` processor has no
  `send_batch_max_size`; one metrics pipeline into one `otlphttp` exporter;
  the syslog option ships commented out on the port the compose file
  publishes when it is uncommented;
- `docker-compose.yml` mounts the config `STORAGE_ARRAY_COLLECTOR_CONFIG`
  names, defaults the two optional settings, and starts each exporter pinned,
  unpublished, credential-free and read-only under its own profile;
- `install.sh` gives each config the platform and profile that match it,
  downloads every file, writes exactly the variables the configs read (the
  user's quoted), reuses them on a re-run, recreates the container so a re-run
  starts the config it just downloaded (`--force-recreate`), and installs
  where the systemd unit and `troubleshoot.sh` look; `troubleshoot.sh` probes
  the array the way each config scrapes it and hands the API token to curl on
  stdin.

### `StorageArrayAgentScripts.test.js`

Runs the Storage Array Agent's `install.sh` and `troubleshoot.sh` for real in
a scratch directory, with `docker` and `curl` replaced by recording stubs. It
pins what the installer writes for each array type (config, compose profile
and platform agree; the address loses its scheme; the `.env` is mode 600 and
quoted for Compose; a re-run reads it back without asking; a sha256 of every
file it installed is recorded in `.agent-files.sha256`, so an upgrade keeps
only a file you edited as `<file>.bak.<timestamp>` — not the configs a version
bump changed — and, with no record, keeps every file that differs; every
profile's exporter is stopped before `docker compose up -d --force-recreate`,
so a re-run starts the collector on the config it just downloaded), and what
the doctor concludes from each answer the array probe can get: a native
FlashArray, a refused token (the array's `401` or the exporter's `failed to
login`), a FlashArray without the native endpoint (`404`), an untrusted
certificate, an exporter whose profile is off, a FlashBlade, a misconfigured
endpoint or array name — and that the array's API token never appears on a
command line.

### `ProxmoxCephAgentInstallers.test.js`

Runs the Proxmox and Ceph agents' `install.sh` for real in a scratch
directory, with `docker`, `curl` and `ceph` replaced by recording stubs.
Running either script again is the upgrade (the dialog beside an outdated
agent version offers it), so the suite pins that a re-run keeps the answers:
every variable `docker-compose.yml` reads is read back from `.env` exactly as
Docker Compose reads it — including an unquoted `.env` from the previous
script and values added by hand (`PVE_VERIFY_SSL`,
`ONEUPTIME_AI_INVESTIGATION`), which that script dropped — an exported
variable still overrides it, and nothing is asked again (the AI agent's
questions and the offer to create the Ceph client run on a fresh install
only). It also pins that values are written quoted for Compose and the
`.env` is mode 600; that a file the reader edited is kept as
`<file>.bak.<timestamp>` (a sha256 record in `.agent-files.sha256` tells an
edit from an upgrade, and with no record every differing file is kept); that
the images are pulled (a failed pull is not fatal), Compose is started from
`.env` alone and `--force-recreate` starts the collector on the config the run
just downloaded; and that the scripts' `.env` helpers are the VMware and
Database installers' own. Where `docker compose` runs, the written `.env` is
read back through the real `docker compose config`: a cluster name with ` #`,
a token secret with `$` and quotes and the exporter's profile reach the
containers as typed. CI must run that check; elsewhere it is skipped with the
reason logged.

For Proxmox it also pins the node list (`PVE_NODES`) the collector scrapes
pve-exporter's node collectors from, one node at a time: a fresh install
offers the nodes the Proxmox VE API lists (with the token on curl's stdin,
never on its command line) and Enter takes them; a typed bare list is wrapped
in the square brackets the collector reads as a YAML list; a re-run keeps the
list without asking; and an `.env` from before the list keeps reading
`PVE_HOST` alone, with a note naming the nodes to add — which is also what
the real `docker compose config` gives an `.env` that has no list.

### `ProxmoxTroubleshootNodes.test.js`

Runs section 2 of the Proxmox agent's `troubleshoot.sh` with `docker`
stubbed to answer like prometheus-pve-exporter. pve-exporter reads
start-on-boot, replication and the subscription only for the node it queries,
so the suite pins that the doctor scrapes as the collector does — the cluster
collectors once at `PVE_HOST` (`cluster=1&node=0`), the node collectors once
per node in `PVE_NODES` (`cluster=0&node=1`) — names a listed node the
exporter cannot read, warns when the cluster has more nodes than the list,
falls back to `PVE_HOST` alone as `docker-compose.yml` does, and reports a
list without its square brackets as the error that stops the collector.

### `XcpNgAgentConfigs.test.js`

The XCP-ng Agent (`agents/XcpNgAgent`) is config-only: a stock collector
scraping Xen Orchestra's OpenMetrics plugin, which serves every pool that Xen
Orchestra manages from one endpoint. OneUptime registers each pool from what
the config sends, so its shape is pinned, against the names the ingest reads
(`packages/Common/Types/XcpNg/XcpNgTelemetry.ts`, loaded as the module it is)
and the recorded scrape (`Fixtures/XcpNg/XenOrchestraScrape.js`):

- one job, `https://<XO>/openmetrics/metrics` every 60 seconds with a timeout
  that leaves room for a slow pool, the plugin's secret as a Bearer token,
  Xen Orchestra's timestamps kept, and its certificate checked against
  `/etc/oneuptime/xo-ca.pem` (the file `docker-compose.yml` mounts, in the long
  form that never creates it) - `insecure_skip_verify` appears nowhere;
- only `xcp_*` leaves the collector; exactly the eight rate series Xen
  Orchestra types `counter` become gauges, which are every counter it serves
  and the ingest's `XCP_NG_RATE_TYPED_AS_COUNTER_SERIES`;
- `groupbyattrs` on `pool_id` / `pool_name`, then the `resource` processor moves
  them to `xcp_ng.pool.id` / `xcp_ng.pool.name`, stamps `oneuptime.agent.version`
  (the compose pin) and deletes `service.name` / `service.instance.id`, and a
  transform stamps `xen_orchestra.name`; what is left without a pool - in the
  recorded scrape the IPMI host power alone - is dropped; the batch never
  splits a scrape; the exporter is `otlp_http`, the type collector 0.165.0
  knows it by;
- no value a person types is a `${env:...}` on its own, which collector
  0.165.0 reads as YAML (measured: an IPv6 address or a secret like `a: b`
  stopped the config loading, a secret like `TRUE` or `+12` reached Xen
  Orchestra as another value, a name like `XO: lab` arrived as a map): the
  address sits behind `xo=` and is relabeled out, the secret is followed by a
  space HTTP drops, and the name is set inside an OTTL string;
- `install.sh` keeps every variable the compose file reads plus `XO_URL`,
  `XO_TLS_FINGERPRINT` and `XO_CA_FILE`, quotes them for Compose and escapes the
  secret for the collector, shares its `.env` helpers with the VMware and
  Database installers, never turns certificate checking off, never echoes the
  secret, and starts the agent once with `--force-recreate`;
  `troubleshoot.sh` hands the secret and the key to a digest-pinned curl image
  on stdin and checks the chain in the order data travels it;
- OneUptime serves every file of the agent but its README at
  `/install/xcp-ng-agent`.

### `XcpNgAgentScripts.test.js`

Runs the XCP-ng Agent's `install.sh` and `troubleshoot.sh` for real against a
stand-in Xen Orchestra (`Utils/FakeXenOrchestra.js`: HTTPS behind a
certificate the suite makes, the plugin's routes, its secret check and 401
bodies, the recorded scrape), with the real `curl` and `openssl`; only
`docker` and the agent files' download are stubbed, and `xo.example.test`
resolves to this machine. It pins:

- `XO_URL` into `XO_SCHEME` and `XO_ADDRESS`: ports, IPv6 in brackets, upper
  case, no scheme, and the refusals (a path, a user, a bare IPv6 address, a
  port that is not one);
- the certificate trusted exactly one way - this machine's CA bundle when it
  trusts it, `XO_CA_FILE` checked against Xen Orchestra, or Xen Orchestra's own
  certificate pinned by `XO_TLS_FINGERPRINT` in any spelling - else its
  fingerprint shown, and pinned only when someone at a terminal confirms it
  (run under `script(1)`; CI must have it). A fingerprint that does not match,
  a CA that did not issue it, Xen Orchestra's own self-signed certificate (no
  subjectAltName) and a name the certificate does not list each stop the
  install before anything is written, started, or sent the secret; an address
  the certificate does not list takes the name it does (`XO_TLS_SERVER_NAME`);
- the secret checked with Xen Orchestra (the plugin's two 401 reasons, its
  proxy error when the plugin is off, a Xen Orchestra with no pools), never on
  a command line or in the output, written to a mode-600 `.env` quoted for
  Compose and with every `$` doubled for the collector, and Compose started
  from `.env` alone; `http://` works, with its warning;
- a re-run is the upgrade: nothing asked, the pin checked again (a changed
  certificate stops it and leaves the agent as it was), an edited config kept
  as `<file>.bak.<timestamp>`, and a Xen Orchestra that does not answer keeps
  the certificate already trusted;
- the doctor names the first step that fails: Xen Orchestra unreachable, its
  plugin off, a certificate that is not the pinned one (both fingerprints),
  one that names no host, a CA that no longer issues it, a refused secret, no
  pools, a missing `xo-ca.pem`, `localhost` - and reads the collector's own log
  lines for each - and a secret with `$` reaches Xen Orchestra as typed.

### `xcp-ng-agent-scrape-behaviour.sh` and `XcpNgAgentScrapeFixtures.test.js`

Runs the XCP-ng Agent's collector from `agents/XcpNgAgent/docker-compose.yml`,
exactly as it ships but scraping every 5 seconds, against the stand-in Xen
Orchestra in a container (the recorded scrape over HTTPS, losing the unnamed
pool from its third scrape), its own `otlp_http` exporter sending to a
stand-in OneUptime that logs the path and token and hands each export to an
OTLP sink (a second collector of the same image with a file exporter). Its
node half (`Utils/XcpNgAgentScrapeBehaviour.js`) matches each exported
resource to the scrape it came from and checks, sample for sample, that every
served `xcp_*` sample of a pool arrives with its value and time and nothing
else does: one resource per pool with its identity, the eight rate series as
gauges with the values served (also those that went down), no resource
without a pool, and one staleness marker - for the lost pool's
`xcp_pool_connected`. Then a wrong secret, a certificate that is not the pinned
one and Xen Orchestra's own self-signed certificate must each send nothing,
with the collector saying why. It needs docker, node and openssl, and runs in
the Ops workflow.

Its export of the first two scrapes is kept as
`packages/Common/Tests/Server/Utils/Telemetry/Fixtures/XcpNg/AgentOtlpScrape{1,2}.json`
(the README there says how they are normalized), which the ingest's tests read:
every run is held to them, and `--write-fixtures` writes them again after a
deliberate change. `XcpNgAgentScrapeFixtures.test.js` needs no Docker: it holds
the committed files to the recorded scrape, the helper to how it matches a
resource to its scrape, and the script to how it runs.

### `OpenStackAgentInstallers.test.js`

Runs the OpenStack agent's `install.sh` for real in a scratch directory, with
`docker`, `curl`, `id` and `chown` replaced by recording stubs, and three times with
the real `curl` against a local server that answers as OneUptime and Keystone do.
As with Proxmox and Ceph, running it again is the upgrade: every answer is read
back from `.env` as Docker Compose reads it, the credential from `clouds.yaml`, an
exported variable still overrides, nothing is asked again, a file the reader edited
is kept as `<file>.bak.<timestamp>`, and the containers are recreated from `.env`
alone. It also pins what is particular to OpenStack:

- `clouds.yaml` is mode 600 and has one entry per region, named for the region,
  because the exporter's series do not say which region they are from and the
  collector stamps the entry's name on them;
- a secret reaches the exporter as typed: 27 hostile values (`$`, quotes, `#`,
  backslashes, YAML's own syntax and words, spaces at the ends, a tab, a line break)
  go through the script's own helpers and are read back by a real YAML parser, by
  JSON and by the script itself, and the real `curl` carries one to the server;
- a secret is never on a command line, never echoed, and in no program's environment,
  though it was exported, and no line of the script that names one runs a program;
- the exporter's image runs as uid 65532, so a root-owned 0600 file would lock it
  out: run as root the file goes to that user, and run as anyone else the exporter
  runs as them (`OPENSTACK_EXPORTER_USER`);
- a credential Keystone refuses, a region the catalog does not list, or a Keystone
  that cannot be asked stops the install before anything is written, and on a re-run
  leaves the running agent as it is;
- your own exporter (`OPENSTACK_EXPORTER_ADDRESS`) asks for no credential, writes no
  `clouds.yaml`, and turns the compose profile off.

Where `docker compose` runs, the written `.env` is read back through the real
`docker compose config`. CI must run that check; elsewhere it is skipped with the
reason logged.

### `OpenStackAgentTroubleshoot.test.js`

Runs the OpenStack agent's `troubleshoot.sh` with the real `curl` against a local
server that answers as a cloud's Keystone and services, an exporter and OneUptime do;
`docker` is a stub that runs the curl it is asked to run. It pins the access check
`access-matrix.py` is the real-cloud half of. OpenStack has no global read-only role,
and Neutron and Cinder answer a plain reader with a `200` and only its own project,
so a `200` is no proof: a list where every row has one project id, the credential's
own, reads "may be own project only", and shared networks, their subnets and public
images do not count as seeing another project. For each read in `access-matrix.py`
(the suite holds the two lists together, and every read to the access rules file)
it reports reads everything, may be own project only, refused or not deployed, says
which pages and alerts go without it and what to do (each policy line it suggests
must be in `access/policy/`), says which level the answers add up to, and warns when
the credential's own project holds things, because where Cinder has
`enforce_new_defaults` off any role on a project can write there. It replays what five
real clouds answered each level, from `packages/Common/Tests/Fixtures/OpenStack`, and
holds what it says of each read to the docs' table: Cinder's services and pools, which
only level 1 reads, and Neutron's `409` on an empty project, which it reads as expected.
It also pins the login (the credential and the token only ever on stdin, never on a command
line), the small pages it asks for, the catalog, several regions, the exporter and
the ownership of `clouds.yaml`, and the same script on an install without Docker.

### `OpenStackAgentAccessTable.test.js`

What the agent's docs say each level of access gets, against what real clouds answered.
`openstack-e2e/access-table.py` writes the tables from the recordings in
`packages/Common/Tests/Fixtures/OpenStack/<release>/access/`, one row per read and one
column per level, and this fails when the table on the agent's README, its docs page or
its in-app guide differs from what the script prints, so none is ever written from
memory. It runs the script on recordings written in the test, for each rule that decides
a cell, and holds the prose around the tables to the recordings: every write at level 1
answers `401`, every write at level 2 is refused, and a plain reader created a volume
everywhere but Hibiscus.

### `OpenStackAgentWithoutDocker.test.js`

Runs `install.sh --without-docker` for real, with `id`, `uname`, `useradd`, `chown`,
`systemctl` and `curl` replaced by recording stubs and the install's folders under
a scratch directory. Each release archive is held to a sha256 kept in the script. The
stubs' archives are not the real ones, so the tests that need a download to pass run
a copy of the script with its checksums replaced; the real script refuses them, and
the suite pins that nothing changes when it does. It also pins that the versions are
the ones `docker-compose.yml` pins; that files land where the units run them from,
under a root umask of 077; that `clouds.yaml` belongs to the exporter's own system
user; that `.env` is quoted for systemd, which reads it by rules of its own; that a
re-run needs no flag and keeps every answer; that the README's uninstall removes what
the install added; and that the units run what the installer put down, with the
flags and defaults of `docker-compose.yml` and `systemd-analyze verify` (skipped
without systemd, except in CI). The real release URLs, the archives' layout and
systemd running these units are not checked here.

### `VMwareAgentWithoutDocker.test.js`

The VMware agent also installs without Docker: the `otelcol-contrib` release
the agent pins, run by systemd with
`agents/VMwareAgent/systemd/oneuptime-vmware-agent-native.service`. The suite
lifts the install, settings, start, upgrade and uninstall commands out of the
docs page's systemd tabs (`telemetry/vmware.md`) and runs them for real, with
the install's `/opt` and `/etc/systemd/system` moved under a scratch root and
`sudo`, `sudoedit`, `systemctl`, `curl` and `uname` replaced by recording
stubs. It
pins that the release the agent pins is downloaded for the machine's
architecture (`x86_64` → `amd64`, `aarch64` → `arm64`) and that a release it
cannot download stops the install before anything is installed; that every
file lands where the unit runs it from with a mode the service's throwaway
user (`DynamicUser=`) can read, even under a root umask of 077; that `.env`
is `0600` before the password goes in, and a re-run keeps it; that the
service is enabled and restarted; that the upgrade replaces the binary, the
config and the unit, keeps `.env` and restarts; and that the uninstall
removes exactly what the install added. It also holds the unit to the files
the docs install, to the defaults `docker-compose.yml` gives, to its sandbox,
and to `systemd-analyze verify` (skipped without systemd, except in CI); and
pins that `troubleshoot.sh`, pointed at such an install, says it runs without
Docker and never calls docker.

### `vmware-agent-native-install.sh`

Not part of `npm test`: it needs docker, python3 and network access. It runs
the same docs commands end to end, as written, by a sudo user inside a
systemd container (`--privileged`, cgroup v2), against a vCenter simulator
(govmomi's `vcsim`, pinned by version and sha256) and a stand-in OneUptime
that records what reaches `/otlp/v1/*`. The pinned collector release is
downloaded from GitHub and runs under the shipped unit; the agent's own files
come from this checkout. It checks that systemd verifies the unit and runs the
collector as a dynamic user with no capabilities; that an AD-style
`DOMAIN\user` and a password with `$`, `#`, spaces, quotes and a backslash
reach vCenter as typed (vcsim refuses any other login); that metrics arrive
with the ingestion key, the vCenter name and the agent version and without
`service.name`; that another collector holding `localhost:8888` does not stop
it (its own counters are on `127.0.0.1:8890`); that ESXi syslog, uncommented
as the docs say, arrives as logs with nothing to publish; and that the upgrade
and the uninstall do what the docs say. `--image` picks the distribution
(apt or dnf). The "Ops Config Test" workflow runs it on every PR twice: on
Ubuntu 24.04 (systemd 255) and on Rocky Linux 8 (systemd 239, as RHEL 8 ships
it), the oldest systemd the docs support. That second run is what showed that
systemd 239 drops a backslash inside single quotes — `'DOMAIN\user'` logged in
as `DOMAINuser` — which is why the docs double-quote the user and password.
The pinned vcsim archive is kept in `VCSIM_CACHE_DIR` (default
`~/.cache/oneuptime/vcsim`) and fetched with
`Scripts/GHA/fetch_pinned_artifact.sh`, so a copy that still matches the pin
is used without the network and a download rides out GitHub's release CDN
bursts; the workflow keeps that directory in the Actions cache, keyed on the
pin (`--print-vcsim-pin`), and fills it in a step of its own
(`--fetch-vcsim`).

```sh
cd Tests/Ops && npm run vmware-agent-native-install
```

### `ContainerAgentAiInstallers.test.js`

Runs the Docker, Podman and Docker Swarm agents' `install.sh` for real in a
scratch directory, with `docker`, `podman` and `curl` replaced by recording
stubs (no daemon or network needed; the Swarm installer runs under `sh`, and
`INSTALL_DIR` points it at the scratch directory). It pins what they hand the
OneUptime AI agent: `ONEUPTIME_AI_ALLOW_WRITES` reaches it as exactly `true`
or `false`, read the way the agent reads it, so the script never says
"read-only" over an agent that applies fixes; the Swarm installer writes
`ONEUPTIME_AI_PROTECTED_TARGETS` into `.env` next to the write switch and the
write targets (so a later `docker compose up -d` cannot drop the protection),
keeps both target lists on a re-run unless the variable is passed, and makes
the `.env` (it holds the ingestion key) mode 600; and on a node that is not a
swarm manager it leaves the AI agent out and stops (never `rm -f`s) one it
installed there before.

### `ContainerAgentInstallers.test.js`

The same three `install.sh`, run the same way, for what they hand the
collector. `DOCKER_API_VERSION`: none set, none is passed (the images leave it
empty, so the collector negotiates); one set when running the script reaches
the collector and the AI agent. Podman's socket and storage: the installer
mounts what the Podman it runs as reports (`podman info`), the user's own
socket and `~/.local/share/containers/storage` for rootless Podman (with the
`XDG_RUNTIME_DIR` / `XDG_DATA_HOME` defaults when Podman does not say), at the
rootful paths inside the containers where the collector's config looks — it
used to mount the rootful paths whatever the mode, so a rootless install never
started — and with the socket off it stops before starting anything, with the
`systemctl` command for that mode. The Swarm node's name: the installer writes
the daemon's name (`docker info --format '{{.Name}}'`, the hostname
`docker node ls` shows) into `.env` as `DOCKER_SWARM_NODE_NAME`, keeps one given
when running it, and keeps only a hostname's characters (the name goes into an
OTTL string). Log operators of your own (`ONEUPTIME_LOG_OPERATOR_1` to `_5`,
issue #11225): with none set nothing is checked or passed, and an empty one is
not passed; a set one is run through the collector's `validate` in the agent's
image, with the agent's settings, before the agent is touched, and then reaches
the collector alone; one the collector refuses stops the script with its
message, and the agent is neither removed nor started again. The Swarm
installer writes them into `.env` single-quoted, checks the new `.env` with the
Compose file's config check before it replaces the old one, keeps one `.env`
has when run again without it, and refuses one holding a single quote.

### `ContainerAgentConfigs.test.js`

What the container agents' collector configs send, from the parsed YAML. The
Docker Swarm agent copies Swarm's `com.docker.swarm.service.name` and
`com.docker.swarm.node.id` task labels onto each task's metrics as
`docker.swarm.service.name` and `docker.swarm.node.id` (the receiver puts them
on the resource, so ingest stores them `resource.`-prefixed), and stamps
`docker.swarm.node.name` from `DOCKER_SWARM_NODE_NAME`, left off when that is
empty, on the node's metrics and container logs but not on the cluster's
inventory; the keys the worker's Service Name and Node Name filters read are
those keys, `resource.`-prefixed; and it never stamps `host.name` or runs
`resourcedetection`. Every agent's receivers are all in a pipeline, and so are
its processors: one defined but in no pipeline never runs, and the metric it
makes (`container.cpu.utilization`, `container.restarts.increase`) is never
sent. The Docker and Podman agents send restarts both ways (see
`ContainerAgentRestarts.test.js`). They tail no inventory snapshot: their
images, the upstream collector with the config copied in, have no shell, so
the `entrypoint.sh` and inventory poller that sat beside the config never ran,
and every script left in those folders has to be `install.sh` or one the image
copies in.

Every collector an agent runs is bounded however it is started (#12456,
#12618): `GOMEMLIMIT` is its memory limiter's `limit_mib`, and its container's
limit a quarter above that, as `mem_limit` in a compose file, `--memory` in the
Docker and Podman agents' `install.sh`, and `MemoryMax` in the systemd unit of
an install without Docker. The OpenStack agent's own limiter follows
`OPENSTACK_AGENT_MEMORY_LIMIT_MIB`, which a very large cloud raises, so its
collector has no fixed limit, in Compose or under systemd: `GOMEMLIMIT` follows
the setting, and should the collector ever outgrow the machine it is the first
thing the kernel stops (`oom_score_adj` and `OOMScoreAdjust` at 1000, #12617).

### `AgentTroubleshootTokenCheck.test.js`

Runs the ingestion-key check of the Ceph, Proxmox, OpenStack, VMware, Storage Array,
XCP-ng and Docker Swarm agents' `troubleshoot.sh` (with `docker` stubbed) and of the Kubernetes agent
chart's (with `kubectl`, and the local `curl` and `sleep`, stubbed) against
each answer a OneUptime server can give (GH#3978). Ingest refuses a bad key
with 401 (missing, unknown, expired) or 422 (disabled, or a browser key from a
collector). The matrix pins the verdicts:

- a browser key that `/otlp/v1/validate` accepts is still refused;
- on a server without that route, `/otlp/v1/metrics` answering 401/422 is a
  refused key, not "reachable";
- the `/fluentd/v1/logs` fallback reads 401/422 and "Missing ingestion token"
  as a refusal, still reads an old server's 400 "Invalid service token" as one,
  and calls a probe with no HTTP answer inconclusive, never "Token ACCEPTED".

The Docker Swarm check has no `/fluentd` fallback, so there an old server that
does not refuse the key stays inconclusive.

With the collector down there is no container environment to read, and the
Ceph, Proxmox, OpenStack, VMware, Storage Array and XCP-ng checks fall back to the `.env` their
`install.sh` writes quoted for Docker Compose: the suite pins that they read
it as Compose does, so the probe asks the URL and sends the key without the
quotes.

### `ContainerAgentDockerApiVersion.test.js`

The `docker_stats` receiver has to name the Docker Engine API version it speaks,
and a daemon refuses a client _newer_ than its own maximum. With a literal
`"1.44"` baked into the image there was no way out on Docker Engine 20.10 (max
API 1.41) short of replacing the config: the receiver fails to start, the
collector exits with it, and the container restart-loops. The version is the
`DOCKER_API_VERSION` environment variable, and it is **empty** by default — in
the image `ENV`, in each compose file's pass-through (`${DOCKER_API_VERSION:-}`)
and in the Swarm inventory poller — so the collector negotiates the version with
the daemon. It used to default to `1.44`, which kept the restart loop for every
Engine from 20.10 to 24 until someone found the variable.

Everything this suite asserts was **measured** against
`otel/opentelemetry-collector-contrib:0.161.0` and a real daemon, not assumed —
see the header comment for the full table. Three measurements matter:

| `api_version`         | on the wire            | collector             |
| --------------------- | ---------------------- | --------------------- |
| omitted               | `/v1.44/`              | starts                |
| `""` (unset or empty) | `HEAD /_ping` then max | starts                |
| too new / too old     | —                      | exits, pipeline fails |

So the receiver's own default is **1.44**, and `1.25` is its accepted _minimum_,
not its default. The configs used to say the opposite ("the receiver default is
`1.25`, which modern daemons reject"), which made an unset variable look
dangerous when it is not; a test now fails if that claim comes back.

An empty `api_version` is safe: the receiver falls back to Docker SDK
**auto-negotiation** — one `HEAD /_ping`, then the daemon's own maximum (the
SDK negotiates down to API 1.40) — which works against any daemon the agents
support. That is why empty is the default, and the READMEs and docs pages say
so; a test keeps that documentation honest, and another fails if `1.44` comes
back as a default anywhere the agents ship it.

The config itself keeps a plain `${env:DOCKER_API_VERSION}`: an unset variable
expands to empty too, which is the same negotiation.

The Swarm inventory poller is the other client of that API. Rather than
pattern-matching its source, the suite **runs** the script's `API_VERSION`
resolution block under `sh` and asserts the URL it produces: unset or empty →
`http://localhost` (unversioned, the curl analogue of negotiating: the daemon
serves it at its own version), explicit → that version. It also asserts
`agents/DockerSwarmAgent/docker-compose.yml` passes the variable to the
`oneuptime-docker-swarm-inventory` sidecar, the container that actually runs the
script, which the collector service's entry does not reach. (The Docker and
Podman agents' pollers were never wired into their images and are gone; see
`ContainerAgentConfigs.test.js`.)

The remaining blocks are cross-checks: a **lockstep** comparison so a change
applied to one agent and not the rest fails; a check that the agents baking an
image are exactly the ones with a `Dockerfile.tpl`; a check that `AGENTS` covers
**every** `docker_stats` receiver in the repo, so a fourth agent added later with
a literal pin cannot slip past; and a **locale parity** check that all 16
translations of `docker-host.md` and `podman-host.md` document the variable and
carry the troubleshooting entry, since the English page racing ahead of the other
15 is the normal way this rots.

### `ContainerAgentDockerApiVersionRuntime.test.js`

The runtime counterpart. The suite above pins the _shape_ of the plumbing by
reading files; this one pins the _behaviour_ that shape exists to produce, by
running the pinned collector image against a real daemon: a version above the
daemon's maximum kills the collector, one below its minimum does too, and an
empty value — the shipped default — starts fine via auto-negotiation, while the
old pinned `1.44` is refused by a daemon older than it.

It needs Docker and pulls an image, so it is **off by default** and never runs in
the normal `npm test` or CI path:

```bash
RUN_CONTAINER_AGENT_RUNTIME_TESTS=1 npm test
```

It adapts to whatever daemon it finds — the API version bounds are read from that
daemon, and any case the daemon cannot demonstrate (for example `1.25` on a
daemon whose floor is low enough to accept it) is skipped with a reason rather
than failed. A guard test that always runs reports why the suite is idle, so it
cannot rot into permanent silence.

### `ContainerAgentCpuUtilization.test.js`

The Docker, Podman and Docker Swarm agents' `container.cpu.utilization` and
`container.memory.percent`. The `docker_stats` receiver computes its own CPU
percent from one stats sample: since collector 0.150.0 its Docker client asks
for a one-shot sample, which carries no previous reading (and Podman's
Docker-compatible API never sends one), so it divides all the CPU a container
used since it started by all the CPU the host used since it booted - a flat
line near zero that never follows the load. So the agents turn it off and build
`container.cpu.utilization` from `container.cpu.usage.total`: a copy,
`cumulative_to_delta` (CPU time since the previous scrape), `delta_to_rate` (per
second) and a scale to percent of one core with the unit `%`. The same last
processor gives `container.memory.percent` - a 0-100 figure the receiver labels
`1`, the unit of a 0-1 fraction - the unit `%`, and a description that says
what it is a percent of (the container's memory limit, or the host's memory
when the container has none).

The suite holds the three configs to that: the receiver's own figure off and
the counter it is built from on, the four processors exactly as written and
identical in all three agents, run in order right after `memory_limiter` in the
metrics pipeline only, under the names collector 0.161.0 gives them (not the
deprecated `cumulativetodelta` / `deltatorate` aliases), and the arithmetic:
10^9 ns of CPU per second is 100%, and a quarter of a core, one and a half
cores, idle, a restart and a burst read 25, 150, 0, nothing and 30%.

### `container-agent-cpu-utilization-behaviour.sh`

What those processors DO, in the collector the agents are built FROM. For each
agent it lifts them out of the config as shipped and posts six 30-second scrapes
of two containers to them, in order (25%, 150%, 0%, a restart that sends
nothing, 10%; and 1% throughout - the customer's container), then runs the
agent's whole metrics pipeline against the machine's Docker daemon, with a
container held to half a core by its CPU quota: `container.cpu.utilization`
reads 50% (within 15 points), equals the rate of `container.cpu.usage.total`,
and `container.memory.percent` is usage over limit, in `%`; in both parts each
percent carries the description the agents set. The Podman agent's
receiver is pointed at the Docker socket, so that run checks its pipeline, not
Podman's API. It needs docker; the "Ops Config Test" workflow runs it after
`agent-cpu-names-behaviour.sh`. `Utils/ContainerAgentCpuBehaviour.js` builds its
configs and payloads and checks what comes out.

### `ContainerAgentRestarts.test.js`

The Docker and Podman agents' `container.restarts.increase`. The `docker_stats`
receiver's `container.restarts` is the engine's RestartCount for a container: a
lifetime total that only its restart policy raises, and that a manual restart
or a recreated container starts again at 0. A monitor can only take the
difference of samples inside one minute, so Container Restart Loop used to
miss every restart between two minutes' samples - about half of a crash loop
at the 30-second interval - and read a manual restart as the whole count in
one minute. So the agents copy `container.restarts` as
`container.restarts.increase` and turn the copy, with `cumulative_to_delta`,
into the restarts since the previous sample of the same container, whatever
the gap; the template sums it, and `container.restarts` goes on unchanged for
the charts.

The suite holds both configs to that: the receiver's count on, the two
processors exactly as written and identical in both agents, run in the metrics
pipeline only, right after the CPU processors and before `resource`; only the
copy turned into increases; `initial_value: drop`, because "auto" would send a
container's lifetime count as its first increase after every agent restart; a
staleness of 2 hours, far past the template's 15 minutes. And the arithmetic:
increases across 30 seconds, five minutes and an hour; nothing for a manual
restart's sample; restarts between two minutes' samples counted in full where
the old per-minute growth saw none. It also holds the checks of the behaviour
script below to the same arithmetic, so that script fails only on what the
collector does.

### `container-agent-restarts-behaviour.sh`

What those processors DO, in the collector the agents are built FROM. For each
agent it lifts them out of the config as shipped and posts seven samples of two
containers to them, in order - 30 seconds, five minutes and an hour apart, with
a manual restart among them - and checks that every sample but the first sends
the restarts since the one before (as a delta covering the time between them),
that the restart's sample sends none, and that `container.restarts` comes out
as it went in. Then it runs the agent's whole metrics pipeline against the
machine's Docker daemon and a container that exits a second after it starts,
under `--restart=always`: its count must grow, the increases must add up to
exactly that growth, and some of its samples must have been taken while Docker
was restarting it (Docker reports such a container as running and answers a
stats request for it with empty stats, a memory limit of 0) - which is what
lets the agent count the restarts of a container that is hardly ever running.
The Podman agent's receiver is pointed at the Docker socket, so that run checks
its pipeline, not Podman's API. It needs docker; the "Ops Config Test" workflow
runs it after `container-agent-cpu-utilization-behaviour.sh`.
`Utils/ContainerAgentRestartsBehaviour.js` builds its configs and payloads and
checks what comes out; the real-daemon config is the CPU helper's.

### `swarm-agent-inventory-behaviour.sh`

What the Docker Swarm agent's collector reads of the files its inventory
poller (`agents/DockerSwarmAgent/inventory-snapshot.sh`) writes. The poller
rewrites the inventory and the swarm's metrics through a rename, and the
collector knows a file by its first kilobyte (its fingerprint): a file that
starts like one it has already read is taken for that file and read from
where it stopped. The inventory used to start with the swarm's first node,
the same bytes every time, so a calm swarm's identical snapshot was never read
again (its inventory aged out of OneUptime 15 minutes after the agent
started), and in a bigger swarm nothing past the first kilobyte changed in
OneUptime. It lifts the agent's `filelog/inventory` and
`otlpjsonfile/inventory` receivers out of its config as shipped, runs the
real poller three times against a stand-in for a manager's API (the second
snapshot identical to the first, the third changing only its last node, past
the first kilobyte), and checks that the collector read all three in full -
every node of each, the change - and each one's metrics. It needs docker, jq
and node; the "Ops Config Test" workflow runs it after
`container-agent-restarts-behaviour.sh`.
`Utils/DockerSwarmInventoryBehaviour.js` builds the stand-in API, the config
and the checks.

### `DockerSwarmInventorySnapshot.test.js`

What the poller writes, run for real under `sh --once` against the same
stand-in API (a `curl` first on PATH that answers each endpoint from a file):
the Snapshot line each inventory opens with, unique to the snapshot; each
manager's reachability as `docker node ls` says it (Leader, Reachable,
Unreachable - it used to read Reachable for any manager but the leader); each
node's address, size and Swarm's message; each service's mode (the job modes
too), stack, image without its pinned digest, last rolling update and the
tasks that failed or were rejected in the last hour with the newest one's
error and exit code; each current task's name as `docker service ps` names it
(a global service's after its node), its service, since when it is in its
state and its container; and the metrics line - `docker.swarm.node.ready` per
node, the replicas each replicated or global service wants and runs, a job's
none, one reading time in its first bytes, and no reading at all when the API
cannot be read. It needs jq: without it the suite is skipped with the reason
logged, except under CI, where it fails.

### `agent-event-severity-behaviour.sh`

What the Kubernetes agent does to the Kubernetes Events it watches, in the
collector the chart ships (and in 0.96.0, which an upgrade with
`--reuse-values` keeps). It renders the chart, lifts the logs pipeline's
`resource` and `transform/severity` processors out of the cluster collector's
ConfigMap as rendered, and feeds them the records the k8sobjects receiver sends
for the Events of issue #5179 - OOMKilling on two nodes, FailedGetResourceMetric
and FailedComputeMetricsReplicas on HPAs in `aks-istio-system` and
`app-routing-system`, each added, repeated and deleted - beside a Normal Event
and a pulled Pod spec. Every Warning must leave as WARN, everything else as
INFO, each stamped with the cluster's name and none dropped. A watched Event's
body wraps the Event under `object`; the rule used to read the watch's own
`type` (ADDED, MODIFIED) and marked every warning INFO. It needs docker and
helm; the "Ops Config Test" workflow runs it after
`agent-metric-filter-behaviour.sh`.

### `agent-log-severity-behaviour.sh`

The level a pod or container log line leaves the agents with, and its time, in
the real collector (issues #10972 and #20462). It writes the corpus of `Utils/LogSeverityCorpus.js`
(and its prose, on both streams) to disk as each runtime does — a Kubernetes
node's `/var/log/pods` in containerd's CRI lines, Docker's json-file logs,
Podman's k8s-file logs, whose times end in the host's offset from UTC — one
container per case, and runs each config's
`filelog` receiver exactly as it ships (read from the start of the files) in
the collector it runs on: the Kubernetes agent's DaemonSet as the chart renders
it, on the collector the chart pins and on `0.96.0` (which `--reuse-values`
keeps), each also with `filters.logs.minSeverity=ERROR`; and the Docker, Docker
Swarm and Podman agents' configs on the collector their images are built
`FROM`. Every case must leave once, at the corpus's level and with the time its
line was written at, with no severity text where it has no severity and without
the scratch `severity_text` attribute; with the filter, everything below ERROR
must be dropped and every line with no severity kept; and the collector may log
no error for a line (a route that admits what its parser cannot parse logs one
per record, and so does a time in another form than its layout).
`CONFIG_ROOT` runs it against another checkout's configs, which is how a config
from before a fix is shown misreading the corpus. `Utils/LogSeverityBehaviour.js`
does the work, and `ContainerAgentLogSeverity.test.js` checks that its files
land where each config reads them. It needs docker and helm; the "Ops Config
Test" workflow runs it after `agent-event-severity-behaviour.sh`.

`--throughput` (issue #12463) measures the chain instead: the corpus 200 times
over (`THROUGHPUT_REPEATS`) in eight pod log files, through the DaemonSet's
receiver as the chart renders it, in a container held to the DaemonSet's CPU
limit, once with the chain and once with every line sent past the readers to
the stdout fallback, for three rounds (`THROUGHPUT_ROUNDS`). It prints the
median lines a second and CPU microseconds a line of each, the CPU read from
the container's cgroup so it holds on a busy machine, and what the readers
cost. Helm flags after it go to the render (`--set image.tag=0.96.0` measures
the collector `--reuse-values` keeps), and with `CONFIG_ROOT` it measures
another checkout's chain, so a change is measured before and after. No
workflow runs it.

### `agent-restarts-increase-behaviour.sh`

What the Kubernetes agent sends for container restarts, in the collector the
chart ships (and in 0.96.0, which an upgrade with `--reuse-values` keeps, where
the gauge is made a sum in datapoint context). It renders the chart and lifts
both of the cluster collector's metrics pipelines out of its ConfigMap as
rendered: `metrics/restarts-increase` (all but `memory_limiter`) into the
`forward/restarts-increase` connector, and `metrics`, which receives from it
(all but `memory_limiter` and `batch`), with a stand-in in place of
`k8sattributes`, which needs a cluster: it adds each pod's workload names by
the pod's UID, as `k8sattributes` finds them. It posts, in order, seven samples
of what the `k8s_cluster` receiver sends for seven containers - of a
Deployment, a StatefulSet, a DaemonSet, a CronJob's Job and a pod of no
workload, 30 seconds, five minutes and an hour apart: `k8s.container.restarts`
as an int gauge on the container's own resource, keyed by `container.id`,
which changes with every restart because the kubelet runs each one as a new
container, with `k8s.container.ready` beside it and a pod's `k8s.pod.phase`,
and no workload name. `k8s.container.restarts.increase` must come out as a
monotonic delta sum without `container.id`, stamped with the cluster's name: a
crash loop's restarts since each sample before, nothing for a pod recreated
under the same name (a new UID) at its first sample, nothing for a count that
went down in the same pod, and 0 for a quiet container. Each increase must
carry its pod's workload names, and exactly what `k8s.container.restarts`
carries at the same sample but `container.id`, so a restart never splits a
container's series. The count, the readiness and the phase must come out once
each per sample, as they came in. Kept by `container.id`, the same processors
would count no restart at all. It needs docker and helm; the "Ops Config Test"
workflow runs it after `agent-cpu-names-behaviour.sh`.
`Utils/KubernetesAgentRestartsIncreaseBehaviour.js` builds its config and
payloads and checks what comes out.

### `KubernetesAgentRestartsIncrease.test.js`

Holds `agent-restarts-increase-behaviour.sh` to the arithmetic and to the
chart: the increases it expects are what `cumulative_to_delta` makes of its
samples keyed by the pod (and none, keyed by `container.id`, and fewer, had the
workload names been added before the conversion and found late); its samples
are what the kubelet reports (a new container ID with every count, a recreated
pod under a new UID from 0) and its payloads what `k8s_cluster` sends; its pods
cover every workload name the chart's `k8sattributes` extracts; the processors
it lifts are the ones the template's pipelines list, in order, its stand-in
where `k8sattributes` runs; it refuses a render wired otherwise; its check
passes the export the arithmetic predicts and fails one that kept
`container.id`, lost a restart or a workload name, carries another pod's,
differs from the count, sent another metric, or is not a delta sum from the
previous sample. It also holds the workflow to running the script.

### `agent-job-failures-increase-behaviour.sh`

What the Kubernetes agent sends for Job failures, in the collector the chart
ships (and in 0.96.0, which an upgrade with `--reuse-values` keeps, where the
copy's gauge is made a sum in datapoint context). It renders the chart, lifts
the cluster collector's `transform/job-failures-increase` and
`cumulative_to_delta/job-failures-increase` (the first two processors of its
`metrics` pipeline after `memory_limiter`) and its `resource` processor out of
its ConfigMap as rendered, and posts them, in order, seven samples of what that
pipeline gets for four Jobs - 30 seconds, five minutes and an hour apart:
`k8s.job.failed_pods` as an int gauge on the Job's own resource, keyed by
`k8s.job.uid`, with `k8s.job.active_pods` and `k8s.job.successful_pods` beside
it, a container's `k8s.container.restarts` and a Prometheus counter of the API
server. `k8s.job.failed_pods.increase` must come out as a monotonic delta sum
with the Job's UID, name and namespace, stamped with the cluster's name: a
failing Job's failures since each sample before, nothing for a Job recreated
under the same name (a new UID) at its first sample, nothing for a count that
went down in the same Job, and 0 for a Job that failed long ago. Each increase
must carry exactly what `k8s.job.failed_pods` carries at the same sample - the
Job's name, UID and namespace, its workload - and the same at every sample of a
Job, so the pods it retries with never split its series. Everything else
must come out as it came in: `k8s.job.failed_pods` a gauge at every sample with
its count, the other gauges gauges, and the counter cumulative. It needs docker
and helm; the "Ops Config Test" workflow runs it after
`agent-restarts-increase-behaviour.sh`.
`Utils/KubernetesAgentJobFailuresIncreaseBehaviour.js` builds its config and
payloads and checks what comes out.

### `KubernetesAgentJobFailuresIncrease.test.js`

Holds `agent-job-failures-increase-behaviour.sh` to the arithmetic and to the
chart: the increases it expects are what `cumulative_to_delta` makes of its
samples keyed by the Job's UID, each one Job's own; its samples are what
`k8s_cluster` reports (a UID that changes only when the Job is recreated, a
recreated Job from 0) and its payloads what the `metrics` pipeline gets; the
processors it lifts are the ones the template's pipeline runs first, in order;
its check passes the export the arithmetic predicts and fails one that lost a
failure or the Job's UID, sent a first sample's count, is not a delta sum from
the previous sample, renamed or converted the count itself, turned another sum
into deltas, carries other workload attributes than the count, or splits a
Job's series. It also holds the workflow to running the script.

### `agent-volume-series-behaviour.sh`

Which volume series the Kubernetes agent's node collector sends, in the
collector the chart ships and in 0.96.0, which an upgrade with
`--reuse-values` keeps. It renders the chart, lifts the node collector's
`filter/volume-series` (the first processor of its `metrics` pipeline after
`memory_limiter`) out of its ConfigMap as rendered, and posts it one scrape of
the `kubelet_stats` volume group: the five `k8s.volume.*` series of every kind
of volume a pod mounts, as the receiver names and types it, beside the node's,
a pod's and a container's own filesystem series. Every volume goes in four
times (#10055): as the receiver names it (`k8s.volume.name`, `k8s.volume.type`),
by semantic conventions' `k8s.pod.volume.name` and `k8s.pod.volume.type` on the
receiver's series and on their own `k8s.pod.volume.*` up-down counters, and
under both names at once. configMap, secret and
downwardAPI volumes must be dropped, and a volume typed `projected` whatever it
is called (issue #9842: no collector types one yet, and
opentelemetry-collector-contrib#52198 asks for it); with no type, the service
account token Kubernetes mounts (`kube-api-access-<suffix>`) and the EKS,
Azure Workload Identity, Istio and Linkerd tokens must be dropped by name. A
claim's volume whatever it is called, a generic ephemeral volume typed
`ephemeral` or not, its claim named or not, an emptyDir, a hostPath, a volume
with no type and no token's whole name, and the node's, pod's and container's
series must come out once each, their resources as they went in, under every
name, and the collector must log nothing about the filter (a condition that
fails to evaluate keeps its volume). It needs docker and helm; the "Ops Config
Test" workflow runs it after `agent-job-failures-increase-behaviour.sh`.
`Utils/KubernetesAgentVolumeSeriesBehaviour.js` builds its config and payload
and checks what comes out.

### `KubernetesAgentVolumeSeries.test.js`

Holds `agent-volume-series-behaviour.sh` to the chart's conditions: it reads
the two conditions `filter/volume-series` has in the template, one for each
name a volume goes by (`k8s.volume.*`, then `k8s.pod.volume.*`), and holds
each to its shape (a named volume with no claim, of a type it drops, or that no
name types, with a token's name), the same types and token names for both.
Every type they drop and every token they name is a volume the script sends,
the projected token typed too, beside every volume OneUptime reads; each volume
the script expects kept is one the conditions keep, under every name, and each
it expects dropped one they drop. Its check passes the export the conditions
predict and fails one that dropped a claim's volume or the node's series, sent
a typed projected volume (the export of a filter without the `projected` type,
which sends every pod's token again), sent the small volumes semantic
conventions name (a filter that reads the receiver's names alone), sent a
series twice or changed its resource, or is empty. It also holds the config
the script runs to the filter alone, first after the memory limiter in the
render, on the receiver as the image names it, and the workflow to running the
script.

### `agent-object-trim-behaviour.sh`

What the Kubernetes agent's cluster collector takes out of the Kubernetes
objects it sends (issue #12451), in the collector the chart ships and in
0.96.0, which an upgrade with `--reuse-values` keeps. It renders the chart,
lifts the cluster collector's `transform/k8s-object-trim` (first in its `logs`
pipeline after `memory_limiter`, and after the Route key's redaction on
OpenShift) out of its ConfigMap as rendered, and feeds it the records the
k8sobjects receiver sends: pulled objects (a Deployment applied with
`kubectl apply`, a Pod with no annotations, a Node with annotations of its
own, a Namespace with nothing to take out, a ClusterRole whose only annotation
is kubectl's) and watched ones (an Event, a RoleBinding), beside bodies that
are text where a statement looks for a map. Each object's
`metadata.managedFields` and `kubectl.kubernetes.io/last-applied-configuration`
annotation must go, off the body and off a watch event's `object`, and nothing
else: the object's other annotations, a pod template's own annotations, an
emptied annotations map and the watch event's type stay, every record comes
out once with its attributes as they went in, and the collector logs nothing
about the processor (a statement not guarded on the map it edits logs a
warning for every object without one, on every pull). It needs docker and
helm; the "Ops Config Test" workflow runs it after
`agent-volume-series-behaviour.sh`. `Utils/KubernetesAgentObjectTrimBehaviour.js`
builds its config and records and checks what comes out.

### `KubernetesAgentObjectTrim.test.js`

Holds `agent-object-trim-behaviour.sh` to its job: its records reach all four
statements (managedFields and kubectl's annotation, on a pulled object and on
a watched one) and every shape a statement must leave alone (no annotations,
others only, neither part, text at every level a statement reads); what it
expects of each is the object less those two parts and nothing else; its check
passes that export in any key order and fails one that kept either part, took
another annotation or an emptied map, dropped, doubled or invented a record,
or changed its attributes. It also holds the config the script runs to the
processor alone, early in the render's logs pipeline, on the receiver as the
image names it, and the workflow to running the script.

### `CollectorComponentTypes.test.js`

The types the Kubernetes agent's renamed collector components go by on each
collector (`Utils/CollectorComponentTypes.js`, #9930): `kubelet_stats`,
`host_metrics`, `file_log`, `k8s_attributes`, `k8s_objects`,
`resource_detection`, `cumulative_to_delta` and `otlp_http` from the first
release with each, the old types before. It holds the table to the chart's own
(`kubernetes-agent.renamedComponentTypes`), checks both sides of every rename,
and fails a template that names one of them anywhere but through
`kubernetes-agent.componentType`, or uses a variable for one it does not
declare. The behaviour scripts above name components through it, so each
checks the render it runs against the collector that render is for.

### `DatabaseAgentQueryEventBodyRuntime.test.js`

The runtime counterpart of the query-event check above. It runs each query-event
config's `logs` pipeline processors, as shipped, in the pinned collector image,
feeds them the records the receivers really produced (an empty body, the query
in `db.query.text`, the event's name) through an OTLP JSON file, and reads back
what the pipeline exports: the query text as the body with the attribute kept,
the event name for an event without query text, and a filelog line untouched.
Off by default, like the suite above:

```bash
RUN_CONTAINER_AGENT_RUNTIME_TESTS=1 npm test
```

### `EnterpriseEditionBuild.test.js`

How the Community and Enterprise editions are built, tested and shipped. The
enterprise code lives in `ee/` under its own license, and the split only holds
if the build and CI machinery keeps the two apart. Almost none of that
machinery runs on a pull request (images are published, and the e2e suites
run, only after a merge), so the suite pins the machinery itself:

- **The App image** (`packages/App/Dockerfile.tpl`, rendered for production
  and development with `Utils/DockerfileTemplate.js`). The stage graph is
  `base -> community-build -> enterprise-build -> enterprise`, with `community`
  built from `community-build` and kept last so a plain `docker build` is the
  Community Edition. Nothing the community stage is built from copies or
  mentions `ee/`, and it refuses bundles that contain the ee sentinel strings.
  The enterprise build recreates the `/usr/src/packages` links that
  `ee/package.json`'s `file:` dependencies resolve through, installs ee from
  its lockfile with `--ignore-scripts` before copying the sources, type-checks
  the ee server, rebuilds only the Dashboard and Admin Dashboard with
  `ONEUPTIME_EDITION=enterprise`, refuses bundles without the sentinels, and
  prunes ee's dev dependencies afterwards. Only the enterprise stage sets
  `ONEUPTIME_EDITION`. The development image never copies `ee/`.
- **Every other image**: each `Dockerfile.tpl` in the repository (production
  and development renders, with and without its optional `file.Exists`
  blocks) is checked stage by stage with `Utils/DockerfileContext.js`, and
  only the App's `enterprise-build` and `enterprise` stages may take anything
  from `ee/`. Every image is built with the repository root as its context,
  so `ee/` is always there to take. The check refuses a `COPY`/`ADD` of the
  whole context (`.`, `./`, `/`), of any path with an `ee` segment, of a
  pattern that matches `ee`, or of a variable, in the shell and JSON forms
  with any flags. It also refuses `COPY --from`, `FROM` or `RUN --mount` from
  a stage that holds `ee/`, and a `RUN --mount` bind of the context. Each of
  those has a negative-control test.
- **`.dockerignore` / `.gitignore`**: ee key material, build output and tests
  stay out of `COPY ./ee` and out of git. With
  `RUN_ENTERPRISE_IMAGE_RUNTIME_TESTS=1` (set in CI) a real `docker build`
  proves what `COPY ./ee` ships through the real `.dockerignore`. It includes
  a fixture for every `ee/**/*.<ext>` key pattern listed there.
- **CI**: every core compile/test job deletes `ee/` before it installs
  anything (core is the Community Edition by construction); `compile-ee` and
  `test.ee.yaml` install what ee needs and compile/test it, and `test.ee.yaml`
  also runs App's two Enterprise boundary guards with `ee/` present (their
  ee-direction checks skip without it). Its `test` job is played step by
  step through its real `if`s (`Utils/WorkflowExpression.js`), one failure
  at a time: a red guard leaves every other guard and ee's own tests running
  and still fails the job, a failed `test-setup.sh` leaves the guards
  running, and a failed install skips only the steps that need it (#6572);
  every `steps.<id>` an `if` reads is an earlier step's id. The Build workflow
  builds both App targets and checks each with
  `Scripts/GHA/check_app_image_edition.sh`; the release jobs that enable
  billing (the SaaS e2e jobs) run the `enterprise-` tags, the self-hosted e2e
  jobs the Community ones, and every image merge publishes an `enterprise-`
  tag.
- **Deployment**: no compose file and no Helm template sets `ONEUPTIME_EDITION`,
  which would override the Enterprise image's own marker.
- **The dev loop**: the dev `app` service mounts `ee/` with an anonymous
  `node_modules` volume, nodemon watches `ee/Server`, and `dev.sh`'s
  `install_enterprise_deps` (run for real with a fake `npm`) installs ee's
  dependencies once per lockfile and does nothing without `ee/`.
  `Scripts/Dev/install-node-modules.sh` (also run for real) installs `ee/` last.
- **Helm**: both charts are annotated Apache-2.0, and the fictitious "hardened
  images" claim is gone.

The renderer is cross-checked against gomplate itself, for every
`Dockerfile.tpl` with and without an `SslCertificates` directory. A missing
gomplate fails this check in CI and skips it elsewhere.

### `EnterpriseSbomCoverage.test.js`

`Scripts/GHA/generate_sboms.sh` scans the `enterprise-` tag only for the images
in its hard-coded `ENTERPRISE_IMAGES`. Those should be exactly the images whose
enterprise tag is a separate build: the ones whose Dockerfile has an
`enterprise` stage, which `build_docker_images.sh` builds as a target. The
suite reads the images and Dockerfiles from release.yml's
`build_docker_images.sh --image ... --dockerfile ...` calls. It renders each
template, finds the ones with an `enterprise` stage (using the same line test
as `build_docker_images.sh`, cross-checked against the stage parser) and
asserts that set equals `ENTERPRISE_IMAGES`, which bash reads from the script.

### `BundledOpenSsl.test.js`

OneUptime's own programs make their TLS connections with an OpenSSL compiled
into them, which is no package of an image: syft does not see it, and no scan
would know of a vulnerability in it. `Scripts/Security/AddBundledOpenSsl.js`
adds it to the SBOMs of the Vulnerability gate and of a release. The suite holds
it to the version `rust/Cargo.lock` has, and to every image that has a program
of `rust/`.

### `RustCrateSboms.test.js`

Stripped Rust binaries built without `cargo-auditable` hide their crate graph
from syft, so `Scripts/Security/AddRustCrates.js` walks `rust/Cargo.lock` (and
`ee/Rust/Cargo.lock` for `app-enterprise`) from each image's built workspace
package(s) and appends every reachable external crate as a CycloneDX `pkg:cargo`
component. The suite holds `AddRustCrates.js` to every product image whose
Dockerfile runs `cargo build`, and each of those builds to the lockfile
(`--locked`, #22179), verifies `.github/actions/image-sbom/action.yml`
and `.github/workflows/release.yml` (`generate-sboms`) wire and check out the
files it needs, and verifies `.github/workflows/dependency-audit.yml` and
`.github/workflows/rust.yml` run `cargo deny --locked check advisories` for both
`rust/` and `ee/Rust/` on lockfile changes and daily on `main`.

### `KubernetesAgentOpenShiftAdmission.test.js`

KinD has no SCCs, and `helm install` on OpenShift succeeds whatever the chart
renders: OpenShift refuses a pod later, one at a time, and the pod never
appears. So this stands in for the SCC admission plugin. It renders the
`kubernetes-agent` chart with `helm template` with every option on, takes every
pod template out of the render, and holds it to what OpenShift's SCCs say:

- on `openshift-restricted`, every pod is admitted by `restricted-v2` as written,
  states everything `restricted-v2` would otherwise fill in, and pins no user or
  group ID, and the chart creates no SCC;
- on `openshift`, every pod is admitted by `restricted-v2` or by an SCC its
  service account may use, and only the node pods need one;
- on `standard`, it finds the pods OpenShift refuses there (#5477), so the check
  is not passing because it checks nothing.

It needs `helm`: without it the renders are skipped with the reason logged,
except when `CI` is set, when they fail. GitHub's runners have it.

### `HelmEnvValuesQuoted.test.js`

An env value a chart template writes unquoted (`value: {{ $.Values.x }}`) is
read by YAML's rules for a plain scalar, and the charts' settings are often
credentials and free text: `: ` fails the render, ` #` starts a comment that
silently drops the rest of the value, a leading `*`, `&` or `!` is an alias,
anchor or tag, and `123456`, `yes` or `0x1F` become a number or a boolean
Kubernetes refuses. #7163 found it in the telemetry exporter's headers. This
holds both charts to writing every such value as a quoted string:

- the source: in every template under `HelmChart/`, an env value written as
  one template action goes through the `oneuptime.envValue` helper or ends its
  pipeline in `quote` (or `squote`, which the charts keep for numbers and
  switches). A value built from several pieces may splice in only a Service's
  address pieces (`global.clusterDomain` and the `ports` settings); any other
  setting inside literal quotes or joined to other text is refused, as the
  agent's cluster name was in `"kubernetes-agent-{{ .Values.clusterName }}"`
  (#7336), and is built with `printf ... | quote` instead. The helper also
  leaves the whitespace around a value out, as YAML always did, so a secret
  read from a file with its final newline stays the secret the pods had;
- the render: the `oneuptime` chart with every workload on, in the built-in and
  the external database layouts, with each credential and free-text setting
  it hands its pods set to a value full of YAML syntax and to number, boolean
  and null lookalikes; every env entry that carries one holds it exactly,
  the built-in databases' own StatefulSets included, and the exporter's
  headers reach every workload that sends OneUptime's own telemetry (a
  workload added or dropped fails it);
- the copies: every copy of a setting the chart keeps beside the pods' env
  holds what the pods use (#7337). With each key read from a file (whitespace
  and a final newline around it), on install and on upgrade
  (`helm template --is-upgrade`), the release Secret stores the cluster,
  encryption, probe-registration and probe keys as the pods get them; KEDA's
  TriggerAuthentication presents the cluster key the app compares, in all
  four layouts (inline, inline beside a Secret of the user's, the user's
  Secret, generated); the global Runner and the server get one key; vLLM's
  Secret stores the API key and token the pods read; and the user and
  database the built-in ClickHouse and Postgres, CloudNativePG's Cluster and
  the Altinity installation create are the ones the app connects as and to.

The render needs `helm`, as the OpenShift admission check above does.

### `HelmUnittestAssertions.test.js`

helm-unittest drops what it does not read, without a word: 0.5.1, which the
harness pinned until #11403, had no `failedTemplate` `errorPattern`, and 72
tests passed whatever their messages said. 1.2.1, pinned now, decodes an
assertion with mapstructure, which ignores a key its validator has no field
for (`errorPatern:`, `vaule:`), and reads `not`, `documentIndex` and
`template` only as a boolean, an integer and a string. `--strict` holds a
suite's and a test's own keys, but neither an assertion's nor a test's
`capabilities`. So this holds every suite file under `HelmChart/` to what
1.2.1 reads:

- each assertion has one type that version knows, only the keys its validator
  reads, and the keys it needs to compare anything (an `equal` with no
  `value`, a `hasDocuments` with no `count`);
- each test has asserts, a `matchRegex` pattern does not match any text, and a
  suite and a test carry only the keys they have;
- a refusal (`failedTemplate`) is held to its whole `errorMessage`: not
  `errorPattern`, an unanchored regex that passes for any message holding it;
  not a bare `failedTemplate: {}`, which passes for any failure; and not
  negated;
- each is written so `HelmChart/Tests/suites/assertions-can-fail.sh` can plant
  a wrong message in it, which that suite then requires to fail;
- and each is read by that suite's probe reader,
  `HelmChart/Tests/lib/probe-negated-assertions.awk`, as js-yaml reads it: its
  type, `not`, `template` and `documentSelector`, which tests share an asserts
  list, and which assertions get a probe. On 1.2.1 a negated assertion
  (`notExists`, `notContains`, `not: true` and the rest) passes on a template
  that renders no document, having checked nothing (#11511); the suite puts a
  probe before each one that fails there. An assertion written another way (a
  flow-style list or item, a template in a block scalar) would get no probe,
  or one in the wrong place. The reader's type tables are held to this suite's
  own.

Its tables are read from helm-unittest's source at one version, and it fails
when the harness pins another until they are read again. Planted mistakes, one
of each kind, show it reporting them. It needs no `helm`, and runs the reader
with `awk`.

### `BashCommandStringsReadNoRcFiles.test.js`

A bash that runs a command string (`bash -c`) and is not interactive still
reads `/etc/bash.bashrc` and `~/.bashrc` when it thinks sshd started it: its
stdin a socket, as Node's piped stdin is, and no `SHLVL` in its environment, as
a test that gives a child its own environment leaves it. Ubuntu's
`/etc/bash.bashrc` then fails under `-u`, so the README's uninstall without
Docker printed "PS1: unbound variable" on a development machine and passed in
CI (#11299). Every bash an Ops test starts to run a command string passes
`--norc` first (bash refuses it after a one-letter option); this reads each
such spawn with TypeScript's parser and fails one without it. It also shows the
mechanism where it runs: a `~/.bashrc` of its own is read by a plain `bash -c`
with a socket stdin, and not with `--norc`.

### `ShellChecksRefuseEmptyNeedles.test.js`

`grep -qF -- ""` succeeds on any text, so a shell check that looks for a needle
passed an empty one whatever the log held (#11526). The agent rigs' checks -
the OpenStack install rig's `says` and `never_says`, the Proxmox failover
rig's `failover_says` and `failover_matches`, the collector validation's
`validate_refused` and `schema_refuses`, the NetApp rig's `log_has`,
`prom_has` and `prom_lacks`, the XCP-ng rig's `fake_says` and
`collector_says` - need a cloud, Docker or a stand-in stack, so each is taken
out of its script as written and run with the rig around it stood in for: an
empty needle fails, and a needle the text holds or lacks is scored as before.
The Proxmox checks also read the log whole before searching it, which a match
early in a log past a pipe's 64 KiB needs under `pipefail`.
`Scripts/GHA/Tests/assertions_test.sh` does the same for the release scripts'
shared assertions.

### `KubernetesAgentClusterName.test.js`

OneUptime folds `k8s.cluster.name` into the identity of every Kubernetes
entity it derives, so a component of the `kubernetes-agent` chart that
reports another name reports another cluster. #7336 found both collectors'
`service.name` and the eBPF DaemonSet's `OTEL_RESOURCE_ATTRIBUTES` splicing
`clusterName` inside literal double quotes (a `"` broke the render or the
collector config, a `\` started an escape), and six lines reading the setting
untrimmed while the collectors read it trimmed. This holds:

- the source: no template reads `.Values.clusterName` outside the
  `kubernetes-agent.clusterName` helper, which trims it and refuses a missing
  one;
- the render, with every component on (eBPF, cost, profiling, audit logs) and
  with the API log tailer, for names full of YAML's and OBI's syntax (`"`,
  `\`, `,`, `=`, `: `, ` #`, whitespace around it, digits): every collector
  config parses, and its resource processor, `service.name` and audit log
  reader carry the trimmed name; every env entry that names the cluster holds
  it; and `OTEL_RESOURCE_ATTRIBUTES`, read back the way OBI reads it (split at
  every `,`, cut at the first `=`, spaces trimmed, nothing decoded), says
  `k8s.cluster.name` is that name. A name with a comma cannot be written there
  in any form OBI reads back, so the variable is left out and the cluster
  collector, which inserts the name on every OTLP pipeline, names the eBPF
  spans.

The chart's helm-unittest suite `tests/cluster-name-whole_test.yaml` holds the
same lines name by name.

### `KubernetesAiAgentRelease.test.js`

The kubernetes-agent chart installs the Kubernetes AI agent
(`oneuptime/kubernetes-ai-agent`) by default, at the moving `release` tag, and
the agent needs the same release's server. So release.yml builds and merges it
with version tags only, moves its `release` tags in `push-release-tags` (with
the App's, after the three e2e jobs), and `helm-chart-deploy` waits for that
before it publishes the charts. The e2e jobs need `helm-chart-check` (lint and
render only, the same commands) instead of the deploy, because
`push-release-tags` needs them and the old edge would be a cycle.
`generate-sboms` names the agent's merge, and `finalize-github-release` waits
for the charts.

The suite pins all of that, that the chart's default image, the server's
`KUBERNETES_AI_AGENT_IMAGE_REPOSITORY` and the image release.yml builds are
the same, that build.yml builds the image on every pull request (and that each
of its image jobs warms the base images of exactly the Dockerfiles it builds,
after rendering them and before building them), and that test-release.yaml
builds both architectures on every push to main with the `test` tags. Every
job of any workflow that builds from `Scripts/Dev/docker-compose.dev.yml` is
held to the same warm-up rule, with the Dockerfiles it builds read from the
compose file, what its services `depends_on` included. A build is read from a
`docker compose -f` of that file that can build (`up`, `create`, `build`,
`run`), and from `npm run dev`, read as the root package.json's `dev` script
with its `--services`, which is how the Terraform Provider E2E bring-up builds
`app` and `ingress`, both FROM public.ecr.aws images. test-release.yaml's E2E
jobs used to build their e2e container the first way; they now run the e2e
image the workflow pushes, and the suite pins that they build nothing from the
file and wait for that image's merge. The other npm scripts that build
from it (`build`, `force-build`) are not read, and no workflow runs them. It
also checks every workflow's `needs` for a job that does not exist and for
cycles: GitHub refuses to run such a workflow, and nothing on a pull request
runs release.yml.

### `ResourceAiAgentRelease.test.js`

The resource AI agent (`oneuptime/resource-ai-agent`, built from
`agents/ResourceAIAgent`) is one image for every Docker, Podman, Swarm,
Proxmox, VMware, Ceph, database and host agent, whose compose files run it at
the moving `release` tag next to the collector. Like the Kubernetes AI agent it
needs the same release's server (`/resource-ai-agent-ingest`, and the command
policy it carries a copy of), so it is released the same way: release.yml
builds and merges it with version tags only, `push-release-tags` moves its
`release` tags with the App's after the three e2e jobs, and `generate-sboms`
names its merge.

The suite pins that, that `generate_sboms.sh` scans it (and that every image
release.yml builds is scanned or skipped on purpose), that the server's
`RESOURCE_AI_AGENT_IMAGE_REPOSITORY` (and the agent's copy of it) names the
image release.yml builds, that its package is at `VERSION`, that build.yml
builds it on every pull request after warming its base image, that
test-release.yaml builds both architectures with the `test` tags, that
`test.resource-ai-agent.yaml` runs the agent's own tests and Common-copy check
with the Node major the image runs, and that every file in the repository that
names the image with a tag (compose files, install scripts, READMEs, docs)
names one that is published: `release`, `test`, their `enterprise-` forms, a
version, or a placeholder. There is no `latest`. The workflow helpers it uses
are in `Utils/ReleaseWorkflow.js`.

### `UpdateNpmCli.test.js`

npm bundles its whole dependency tree, so the `tar`, `undici`,
`brace-expansion` and `ip-address` inside `<global root>/npm` are whatever the
npm release was packed with, and `npm audit` over our lockfiles never sees
them. Scanners reported nine CVEs in exactly those four in every Node image,
put there by `npm install -g npm@latest`. Every Node image now runs
`Scripts/Docker/UpdateNpmCli.js` instead: `npm@latest` (never older than the
image's npm), with its dependencies reinstalled by npm's own resolver at the
newest versions npm's ranges accept, checked with the new npm itself
(`--version`, `ls --all --omit=dev`) before and after it replaces anything.

The suite covers the version choice, the install manifest, the order of the
steps, the swap (including the overlayfs `EXDEV` fallbacks and putting the old
npm back when the move fails), and that every failure leaves the image's npm
exactly as it was, with no staging directory behind. With
`RUN_NPM_CLI_UPDATE_TESTS=1` it also updates a real npm 12.0.2 (which bundles
all four vulnerable packages) and uses the result for a real install, and runs
the script inside `node:26-alpine3.24` through the real `.dockerignore`.

### `ImagesRunJavaScript.test.js`

Every Node.js server image (the App in both editions, the Probe, the Runner
and the test server; Home and the ingress run Rust) runs the JavaScript its
build compiled
(`packages/Common/Server/Utils/TsNode/Precompile.js`), and no process of it
loads TypeScript or ts-node. From the files that make each image: its start
script (and the App's migrate script) execs node on the entry's `.js`, with
`PrecompiledSourceMaps.js` first; nothing its production build runs or sets
starts ts-node or sets a `TS_NODE_` variable; its build compiles the package
and Common after the type-check, where its `/usr/src` comes from; the images
that prune (App, Runner) prune ts-node and TypeScript and fail when
either is still there (the check runs here on trees with and without them);
ts-node is a development package of every server; the Enterprise image
compiles `ee/` with the App's tsconfig; the Iron Bank images, the Helm chart,
docker-compose and the release workflows' edition check start them that way.
It also runs `Utils/LoadedModules.js`'s inspector check, which the App's and
the Runner's runtime suites run inside their images, on local processes.

### `ContainerImageHardening.test.js`

What keeps the images free of the rest of what scanners reported, for every
`Dockerfile.tpl`, rendered for production and development:

- every Node image runs the npm update in the stage that ships, before
  anything it installs, and none installs npm with `npm install -g npm`;
- `.dockerignore` lets that one script into the build context, and still keeps
  the rest of `Scripts/` out;
- `.dockerignore` leaves out Common/UI's component screenshots
  (`Components/<Name>/Screenshots`, which only their READMEs show) and any
  other picture under `Common/UI` outside its `Images` folder: every image that
  copies `packages/Common` carried their 1.8 MB (#12658). No file an image runs
  or serves names one, the E2E image's specs and the docs the App serves
  included;
- no image starts `FROM` a full Debian node image (buildpack-deps: compilers,
  kernel headers and ~70 `-dev` libraries), only alpine or slim;
- a production image that installs a compiler removes it after the last step
  that could need it (`apk del .gyp`, or `apt-get purge --auto-remove`);
- tini is started from the path the image's package manager installs it to;
- the Runner still installs the command-line tools the full image provided;
- the Kubernetes AI agent ships only node, tini, the CA store and one kubectl
  binary, copied in from a stage that checked it against a pinned sha256 (the
  download tool never ships), and runs the compiled agent as `node`;
- the resource AI agent installs only the CA store, tini and, from Alpine's
  own packages, two of the programs its executors run (ceph19-common,
  util-linux-misc); the docker CLI and govc come from Docker's and VMware's
  own releases, each copied in from a stage that checked it against a pinned
  sha256 (Alpine's builds had high vulnerabilities: #9830, #10383), with the
  docker CLI at or past the first release built with a fixed Go; it runs the
  compiled agent as `node` by default;
- E2E installs itself with `--ignore-scripts` (its `preinstall` would install
  a second, unpinned set of browsers and WebKit's libraries), only while no
  dependency has an install script, and installs exactly the engines its
  Playwright projects launch;
- the App drops aedes' `examples/` (a `package.json` named like a malware
  package) in the layer that installs it;
- the Nginx base and its test stage's node donor are pinned to the same
  Alpine release, and only the nginx modules `nginx.conf` never loads are
  removed;
- the Nginx image ships nginx, its configuration, `run.sh` and its
  certificate sidecar, `oneuptime-ingress`, compiled in a `rust-build` stage,
  and no Node.js: Node.js 26 is in its test stage alone, which the Nginx
  tests run in;
- the Runner image installs, type-checks and prunes in a build stage that
  does not ship, and the image copies only `/usr/src` out of it: the
  Runner's build toolchain is installed in that stage alone; each App edition
  starts from a runtime stage that installs nothing and copies `/usr/src` out
  of a build pruned from the App's entry, `Migrate.ts`, the external
  calendar's worker and (Enterprise) ee/'s entry;
- no layer of an image that ships holds a test folder, whether Common's or its
  own. The check follows the folders through each stage, so a later `rm` in a
  stage the image is built on does not count: they stay out of the copy
  (`COPY --exclude=Tests`: the Probe, Home, the Test Server, and the Kubernetes
  AI agent, cost agent and log tailer and the resource AI agent) or leave a
  stage that does not ship before the image copies out of it (the App, the
  Runner); Nginx copies none of its package but its configuration and
  `run.sh`. Only the E2E image, which exists to run tests, keeps them: its
  fixtures import Common's test helpers, which is also why `.dockerignore`
  cannot leave them out. Where docker answers, BuildKit builds the Probe's
  copies through the real `.dockerignore`, Common's component screenshots left
  out too;
- an image that starts no npm has none: the browser runner, the test server
  and the image `helm test` runs start `FROM` plain Debian or Alpine and copy
  the node binary out of a stage that ran the npm update, with the libraries
  it is linked with. Built on Node.js's own image, they shipped npm, npx and
  the packages npm brings, whose advisories scanners reported (#22070);
- the collector version is the same everywhere the container agents run it or
  it is validated.

### `NewestPackagesInImages.test.js`

An image that a release ships has its distribution's newest packages each time
it is built, so a fix that Debian or Alpine publishes needs no change of ours:
running the release's workflow again brings it, as the Vulnerability gate says
(#22177). The suite holds each image the gate reads to one of the ways: it
upgrades its packages, or it stands on distroless and takes the libraries that
Debian has newer from Debian, or it has no packages. The second is
`Scripts/Docker/NewerDebianLibraries.sh`, which runs here with stand-ins for apt
and dpkg.

### `AppImageRuntime.test.js`

Opt-in (`RUN_APP_IMAGE_RUNTIME_TESTS=1`, `APP_IMAGE_TAG=<tag>`): starts
`oneuptime/app:<tag>` as Docker Compose starts it, and through curl inside
its container checks that it boots (`/status/ready`), serves each frontend's
page and bundle, the docs and the mermaid build, the API reference and an
agent's install script, signs up the first account, creates a project and a
monitor and reads it back, and that the external calendar's worker thread
(the one code that alone loads `ical.js`) expands a calendar; and that its log
names no missing module.

### `RunnerImageRuntime.test.js`

Opt-in (`RUN_RUNNER_IMAGE_RUNTIME_TESTS=1`, `RUNNER_IMAGE=<tag>`): starts the
built Runner image with its own command, on the host's network, against a
stand-in for the OneUptime server on a free port, and checks that it
registers, runs a runbook's JavaScript step in its sandbox and a Bash step with
the run's inputs, reports both, and answers `/status/live`. A Bash step also
writes its SSH keys, git settings and kubeconfig to its home, `/home/node`, as
user 1000, and runs `node` and `npm`, as steps did on the Node.js Runner; and
every tool the documentation of the Bash step names is in the image. Without
the image it holds that list to the packages `rust/Dockerfile.runner` installs.

### `BrowserRunnerImageRuntime.test.js`

Opt-in (`RUN_BROWSER_RUNNER_IMAGE_RUNTIME_TESTS=1`,
`BROWSER_RUNNER_IMAGE=<tag>`): starts the built browser runner as a probe's
runner runs (its few capabilities, its seccomp profile, Chromium's sandbox
required) and checks that it answers and passes its own health check, runs a
synthetic check in Chromium and one in Firefox with nothing of its own in the
script's reach, and runs none that is sent without its key; and that the image
has no npm, npx or corepack.

### `TestImagesRuntime.test.js`

Opt-in (`RUN_TEST_IMAGES_RUNTIME_TESTS=1`, `TEST_IMAGE=<tag>`,
`TEST_SERVER_IMAGE=<tag>`): runs the chart's own `files/helm-test.js` in the
image `helm test` runs, as the chart's pod does (read-only, without
capabilities), against a stand-in for a OneUptime install that answers and one
that does not, and starts the test server and asks it for a page; and that both
run as user 1000 and have no npm, npx or corepack.

### `HostPostgresPortScripts.test.js`

No npm script of the root `package.json` reaches PostgreSQL on a port of its
own: each takes `DATABASE_PUBLISHED_PORT`, 5400 by default, where the stack
publishes it.

### `lint-app-dockerfile.sh`

Not part of `npm test`, because it needs docker. It renders the App
Dockerfile for production and development and runs
`docker buildx build --check` over the production render for the default,
`community` and `enterprise` targets and over the development render. That
resolves each target's stage graph with BuildKit itself, which the jest suite
cannot. It runs on every PR from the "Ops Config Test" workflow. Each check goes
through `Scripts/GHA/buildx_check.sh`: when public.ecr.aws refuses the base
images with its anonymous-quota 429, it checks again with them taken from
Docker Hub (the same images under the same digests).

```sh
cd Tests/Ops && npm run lint-app-dockerfile
```

### `CancelClosedPrRuns.test.js`

`.github/workflows/cancel-closed-pr-runs.yml` stops a pull request's CI when
the pull request is closed or merged. It does not call the API. Every workflow
that runs on `pull_request` has the concurrency group
`<workflow name>-<PR number>`, and the canceller has one matrix job per
workflow that joins that group with `cancel-in-progress`. Groups are shared
across the repository, so GitHub cancels the run as soon as the job is queued,
without waiting for a runner. Nothing notices when a group stops matching: the
job then succeeds and cancels nothing. So the suite pins both sides:

- the canceller runs on `pull_request` `closed` only (GitHub restricts
  `pull_request_target` on public repositories by default since 2026-12-02,
  and every run on it ended in `startup_failure`, #15024), with
  `permissions: {}`, uses no action (so checks out nothing), and puts no
  `${{ }}` in a script;
- its job has no `needs` and no `if`, has `fail-fast: false`, and joins
  `${{ matrix.workflow }}-${{ github.event.pull_request.number }}` with
  `cancel-in-progress: true`;
- its matrix is exactly the names of the other workflows that run on
  `pull_request`, and those names are unique;
- for a `pull_request` event, each of those workflows' groups evaluates to the
  canceller's group for it, a push to main lands in a different group (a
  merge's own push runs are never cancelled), and none of them runs on
  `closed`.

A new or renamed pull request workflow fails it until the matrix lists it.
Groups are evaluated by a small reader that understands context paths and `||`
and throws on anything else.

### `PullRequestChecksNotOnPush.test.js`

A workflow that checks every pull request does not run again on every push to
main. A pull request's checks run on its merge with main, so the push of the
merge commit tested what had just been tested, and those runs never finished:
main takes a merge every few minutes, the organization runs at most 20 jobs at
once, and each push's run was cancelled by the next merge's or by
`Scripts/Release/PrioritizeReleaseRuns.sh`. None of the last 100 push runs of
Compile, App Test or Common Test since 2026-11-09 finished, and on 2026-11-16
the cancelled push runs took about a fifth of every runner-minute spent
(1,304 of 6,416), on runners pull requests and the release's gate were queued
for. The suite holds every workflow whose `pull_request` trigger has no `paths`
or `paths-ignore` to having no `push` trigger, and to running on main on a
daily `schedule` and on `workflow_dispatch` (`build.yml` is left out, with its
reason: `test-release.yaml` builds the same images on every push to main). A
workflow that checks only the pull requests touching certain paths may run on
pushes touching them, and must filter those pushes by path too. A workflow
whose `pull_request` trigger is limited to `closed` checks nothing of the pull
request (Cancel Closed PR Runs), so the suite leaves it out.

### `PackageTestsRunInCi.test.js`

Every package that has tests has them run by a workflow. The browser runner's
34 test files were run by the workflow of the Node.js probe they came from; it
went away with that probe, and for two weeks nothing ran them, which nobody
noticed, as tests that never run never fail (#22166). The suite takes every
`package.json` in git with a `test` script and test files of its own, and holds
the workflows to running that script, all of it (a shard counts, a run of some
files does not), on a pull request that changes the package: the workflow runs
on every one, or its `paths` name the package's whole folder. `packages/E2E` is
listed with its reason: its `test` is the live suite the e2e image runs.

### `JobsAfterToleratedFailures.test.js`

No job is skipped by a failure another job runs past. Actions reads an `if`
that calls no status function as `success() && if`, and a job's success() is
false once any job before it failed, a job it needs or one before those. So
when a job runs past a failure (`!cancelled()` or `always()`, without asking
for that need's success), each job after it with a plain `if` is skipped by
that failure even when every job it needs succeeded. release.yml's
`finalize-github-release` publishes without the Android agent's APK, an app
or the SBOM scan, and `android-agent-build` fails while the APK's signing key
is not set: 17.1.0 and 17.2.0 published neither the MCP Registry entry, the
coding agent plugin, the infrastructure agent's apt, yum, Homebrew and winget
packages nor the Android agent on Google Play.

The suite reads every workflow and, for each job that may fail, works out the
jobs its failure keeps from running the way Actions does, then fails on each
one with a plain `if` all of whose needs ran. It holds the six jobs after
`finalize-github-release` to `afterEveryNeedSucceeded` (each need's result by
name after `!cancelled()`, for `release`, in `Utils/ReleaseWorkflow.js`), and
evaluates their conditions with success() read over every job before them:
each runs whichever optional job failed, and none runs when a job it needs did
not succeed, the run was cancelled or the branch is not `release`. A planted
publisher with a plain `if` shows the check is real.

### `ReleaseE2ePipeline.test.js`

How the release workflows run the e2e suite. test-release.yaml runs on every
push to main, and a run that has started now finishes (the next push waits
as the one pending run), so the suite pins what that makes load-bearing: one
concurrency group without `cancel-in-progress`; a timeout on every job; every
checkout at the triggering commit, never `ref: ${{ github.ref }}` (a branch
checkout fetches the branch tip as of when the job starts, so a run outliving a
newer push would build the newer commit); `CI_PIPELINE_ID` on every job in any
workflow that runs prerun, so `Scripts/Install/configure.sh` never `git pull`s;
and a token that only reads the repository, as the run makes no tag. GitHub can
refuse the workflow token a ref at a commit whose workflows differ from main's,
so the tag of release.yml's build number points at main's head: its script is
run against a GitHub that refuses it (403) or has given the number to another
run (422).

The SaaS and self-hosted e2e jobs of both workflows run as shards
(`E2E_SHARD`, `packages/E2E/Sharding`): shards 1..N for an N that
packages/E2E's `npm run test-sharding` verifies (its `WORKFLOW_SHARD_TOTALS`),
`fail-fast: false`, `E2E_SHARD` handed to the step that runs the suite, and an
artifact name per shard. Each of test-release.yaml's e2e jobs must wait for
the builds of exactly the images its stack runs, and for no merge, read from
the compose files its start step boots (each file's services merged over the
last, those behind a profile left out) plus the e2e overlay: a job that
started before one of its images was pushed would not fail, it would test the
previous push's image.

Nothing writes the GitHub release once release.yml has published it: every
job with a step that creates, fills or edits the release
(`softprops/action-gh-release`, `ncipollo/release-action`, `gh release
create|upload|edit`) must be one `finalize-github-release` waits for, and the
publish job's own attach steps (the SBOMs, the infrastructure agent and the
apps, built ahead of the release) must all come before the step that
publishes. The app jobs once did not, and 14.0.46 shipped without its Android
APK: the APK finished after the publish, and GitHub refused the upload. The
app builds are waited for but not required, so the suite reads the publish
job's `if` the way Actions does (an `if` with no status function is
`success() && if`). The release publishes after an app build fails, and not
when a job it requires did not succeed, when the run was cancelled, or off
`release`.

release.yml calls terraform-provider-e2e.yml as the release's gate, and a
called workflow reads the caller's `github.workflow` and `github.ref`, so its
concurrency group used to be one group for every release run: a newer release
run, or a re-run of an older one, cancelled the suite of the release in flight.
release.yml now passes its run id as the `release_run_id` input, which the
group reads first. The suite checks that the call passes only inputs the
workflow declares (GitHub refuses to start a run that passes any other), and
works the group out, with `Utils/WorkflowExpression.js`, for two release runs
(different groups), two pushes to main and two pushes to one pull request
(one group each, so the newest still supersedes).

terraform-provider-e2e.yml also runs every night: HashiCorp asks the providers
it lists as Partner for tests that run nightly as a GitHub Action. The suite
checks that it is scheduled once a day, every day, and that a nightly run's
group, read from `github.event.schedule` (which GitHub sets on scheduled runs
only), is not the one main's pushes share, so a merge that lands during the
nightly run neither cancels it nor is cancelled by it.

The same workflow runs the provider's acceptance tests, written with
terraform-plugin-testing, which HashiCorp also asks partner providers to pass.
Go skips them unless `TF_ACC` is set, so the suite pins the step that runs
them: `TF_ACC=1`, `TF_ACC_TERRAFORM_PATH` at the Terraform the job installed
(so nothing is downloaded), `test-env.sh` sourced for the OneUptime and the
project key, and a place after the test account step and both end-to-end
runs.

### `ReleaseCriticalPath.test.js`

What a release run waits for, and what it no longer does. The organization
runs 20 jobs at a time and a release run's jobs queue behind every other
workflow's, so most of a release's hours were queue: 4h42m for 14.0.65, under
two of them work. release.yml now starts each job when it has what it needs
and has fewer jobs between the e2e suite and the publish, under the release
owner's rule: build earlier, never publish earlier.

The suite pins, for every job that publishes (the tags, the draft, the charts,
the publish, the Terraform provider, the npm packages, the store jobs, and
the four agent images that move their own `release` tags), everything it
waited for before, directly or through other jobs, as a floor it may never go
under; and that the tags, the draft, the charts and the publish wait for all
three e2e jobs. Then what moved earlier: the builds of images with version
tags only, and the e2e jobs, no longer wait for `generate-build-number` (a job
may wait for it only if it reads the number or publishes); the e2e jobs no
longer wait for `publish-npm-packages`, which `push-release-tags` needs
instead, and nothing they run installs a package it publishes (the e2e
package's manifest and lockfile, and the Dockerfiles of every image the e2e
stacks boot, name none); `push-release-tags` is one job, not a matrix of ten,
and its step is run with a fake `docker` on PATH, in the `bash -e` Actions
gives a step that names no shell: both tags of every image, from this
version's tags, one image's failure not stopping the others but failing the
job by name, and a refused call retried; and the SBOMs, the infrastructure
agent and the two apps are built while the images are tested, only for
`release` (as the draft, which they used to need), kept as artifacts (one
each, replaced on a re-run, an empty one failing; the infrastructure agent's
job keeps its Homebrew cask and winget manifests in a second one, which the
publish job does not download) and attached by
`finalize-github-release` before it publishes: the apps only when their build
succeeded, under the asset names the release has always had, and the SBOM job
waiting for the merge of exactly the images `generate_sboms.sh` scans.

release.yml runs for a push to `release` and for a workflow_dispatch from any
branch, so every job that publishes (the list above) runs only for `release`:
its own `if` names the branch, or a job it needs does and its own `if` calls no
status function. The tags, the charts, the npm packages, the Terraform
provider, the draft and the four agents' builds say so themselves; the builds
and e2e jobs behind the release still run for any branch.

### `ReleaseE2eImages.test.js`

release.yml's e2e jobs run each image's `-amd64` tag, as test-release.yaml's
do (`TestReleaseE2eImages.test.js`): they need the builds of the images they
waited for and no merge, which took the merges' runner queue (8 to 21
minutes on the releases #5328 measured) off the release's critical path. The
suite holds each job the same way - the tag it boots, the same in every step
that names it, to the tags its stack's amd64 build legs push
(`Scripts/GHA/build_docker_images.sh` run with a fake `docker`), and no step
or env naming a tag a merge pushes (`<version>`, `enterprise-<version>`) -
with the helpers in `Utils/E2eStack.js`, which run each pin step with a
`GITHUB_ENV` file of its own, as `TestReleaseE2eImages.test.js` does. Since
the release publishes the merged tags, `push-release-tags` still needs every
merge and every e2e job, and runs `Scripts/GHA/check_tested_digests.sh`
before the step that moves the tags, over the same images and version, with
nothing letting the move run after it fails: the suite runs both steps for
real against a fake registry, and holds the check to reading exactly the
merged tags the move step moves `release` from, and each one's `-amd64` tag,
from which its merge job (`merge_docker_manifests.sh`, run for real) builds
it. The check itself (which image it compares, the attestation entries it
skips, retries, a tag nobody pushed) is
`Scripts/GHA/Tests/check_tested_digests_test.sh`'s.

### `ReleaseNotes.test.js`

`Scripts/Release/GenerateReleaseNotes.js`, which writes the notes of every
GitHub release. They used to come from an action that worked out its range from
the repository's tags, and a draft has no tag: it took the newest tag for the
end of the range, which is the release before this one, so 14.0.96, 14.0.97 and
14.0.98 each listed what the release before them shipped. It sorted by labels,
which nobody applies, so all of it landed in one folded list.

The suite runs the script against a fake GitHub (nothing here reaches the
network) and pins the range: from the newest published release older than this
one, as numbers, drafts and prereleases left out, to the commit the run built.
Then the changes: every pull request once, every commit pushed straight to
main (GitHub answers those with the release gate, which is no answer), and
neither the gate nor the version bump. Then the sorting of real titles, in both
forms the repository writes them, with a label over a title and what mends the
repository under Maintenance; a title staying text, so that `/install/<agent>`
keeps its placeholder and `@hono/node-server` mentions nobody; and GitHub's
limit on a release body, which would fail the draft step.

A release is not held back for its notes, so it also pins failure: what passes
by is waited out, what cannot change is not, and with `--fallback-on-error` a
GitHub that stays down leaves a warning and a page that links to the changes,
run as the release job runs it. In `release.yml`, `draft-github-release` must
write the notes for this version from the run's commit, ahead of all three
attempts at the draft, and each attempt must read that file.

### `PlaywrightImage.test.js`

The browser jobs run in `mcr.microsoft.com/playwright`, the image Playwright
publishes for each version, rather than installing their browsers' system
packages and fonts from the runner's Ubuntu mirror, which some runners served
at a few dozen kB/s (20 minutes for one install, an `apt-get update` that hung
for three hours). The suite holds every job that runs a browser to the image
(the browser runner's tests need `strace` and `gcc` too, so they run in its own
image, the `test` stage of `packages/BrowserRunner/Dockerfile.tpl`); every job
that runs packages/E2E's suites on the runner to that list; the image's tag to
the one Playwright version every lockfile pins (the image has the browser
builds of its own version only); a job in the image to installing no browser
and nothing with apt, to running as the runner's user (`--user 1001`: Firefox
will not start as root in a home another user owns) with the host's IPC
namespace; its limits: every step after its npm installs has one, and the job's holds
them, 7 minutes of setup and 5 for the pull; and the runner's fonts. The image
lacks DejaVu, which an ubuntu runner has and fontconfig answers for
sans-serif, serif and monospace there, so a page with no web font of its own
drew its words in WenQuanYi Zen Hei and four tests that measure words failed
in the image. Every job in the image runs `.github/actions/runner-fonts`
after its checkout and before its tests; the action's `fonts/` holds exactly
the eight faces of Ubuntu 24.04's fonts-dejavu-core and fonts-dejavu-mono and
their licence; and its `install.sh`, run here with stand-ins for `fc-cache`
and `fc-match`, copies them into the user's fonts, builds their cache, and
fails unless fontconfig answers DejaVu for each family.

### `RunUiSuites.test.js`

`packages/E2E/Scripts/RunUiSuites.js` runs a Dashboard Offline UI group's
suites two at a time (`UI_SUITE_LANES`), since one suite kept about one and a
half of the runner's four CPUs busy and left the rest of a group's runner idle
for twenty minutes. Two suites never run at once when they share a port, a
fixture server or an output directory, each read from the suite's Playwright
config (bundled with esbuild, as Playwright reads it); a config it cannot read
runs alone. The suites start in the order the group lists them, its slowest
first. The run step stops at 35 minutes, and one runner has taken 1.45 times the
minutes of another, so a group that took more than 80% of the limit gets a
warning on the run's page with its three slowest suites: move one to a group
with more room (each group's summary says what it took), or add a group.
The suite holds how the script reads a config and a URL's port, which suite
starts next, and when a group is warned about; runs the script against stub
suites (a fake `playwright` that records when each ran) to hold that two run at
once, two sharing a port never do, an unreadable config runs alone, every suite
runs when one fails, an unknown name fails before anything runs, a slow group is
warned about and a fast one is not, and each suite's lines reach the log (after
its name), its own log file and the step summary; reads every suite App Test's
groups run, none of which may run alone for want of a readable config; and holds
App Test to running each group through the script, two at a time, told the
step's own limit, after installing Common (whose esbuild reads the configs),
with `output/playwright/ui-suite-logs` uploaded.

### `DashboardOfflineUiShards.test.js`

App Test runs Event Overview in quarters, the OpenStack pages in thirds, and the
Workflow Builder suite, Model Tables, Monitor Overview and Security Operations
in halves, one part per Dashboard Offline UI group: a group's matrix sets
`<suite>_shard` ("1/2", "2/2", "1/3" to "3/3", or "1/4" to "4/4"), the job's env
hands it to the suite's config as a variable of its own (`EVENT_OVERVIEW_SHARD`,
`WORKFLOW_BUILDER_SHARD`, `MODEL_TABLES_SHARD`, `MONITOR_OVERVIEW_SHARD`,
`OPENSTACK_PAGES_SHARD`, `SECURITY_OPERATIONS_SHARD`), and the config passes it
to Playwright's `shard`. The suite holds every part to running once, in a group
that runs that suite and sets its key, with one count of parts; the env to
naming the config's own variable, empty where a group sets none (the whole
suite, as before); and each config to sharding by that variable. It reads each
part's config as Playwright does, in a process of its own with the group's value
(a config reads the environment when it is loaded), and holds it to the whole
suite's config but for Playwright's `shard` and `fullyParallel`: a config never
picks a part's tests by lists of its own, so the parts add up to the suite.
Security Operations' `testIgnore`, the specs its two sibling suites run, is the
same in every part.

### `E2EFixtureRouters.test.js`

React Router 7 runs every navigation of a bare `<BrowserRouter>` as a React
transition, which other updates may interrupt. The Dashboard mounts
`<BrowserRouter useTransitions={false}>` (its `src/Index.tsx`), and the offline
fixtures that drew Dashboard pages with a bare one navigated differently from
it: Security Operations' case side menu lit the page being left beside the page
arrived at (14.0.95's gate). The suite reads each frontend's `src/Index.tsx`
and every file under packages/E2E that mounts a router, with TypeScript's
parser (`Utils/JsxRouters.js`): a fixture mounts a `BrowserRouter`, as a JSX
element whose props can be read (another router, a data router or
`React.createElement` needs a rule here first), and turns transitions off
exactly when the frontend it draws does - the Dashboard's when it draws a
Dashboard page or only Common's shells, otherwise the one frontend (Status
Page, Accounts, Admin Dashboard, Public Dashboard) whose pages it draws.

### `E2EPageFitReads.test.js`

A page that fits its window can draw a frame that does not (a table fits its
columns to its card a frame after it paints, a chart keeps its old width until
its ResizeObserver runs), so a check that read the page's width once could fail
a page that fits on a slow runner. Every browser suite reads whether a page
scrolls sideways through `packages/E2E/SuiteHelpers/PageFit.ts`, which reads it
until it fits; the suite fails any other TypeScript file under packages/E2E
that reads `document.documentElement.scrollWidth` or `document.body.scrollWidth`
(an element's own `scrollWidth` is left alone), and checks that the helper
still polls.

### `E2EBoxesInOneFrame.test.js`

Each `locator.boundingBox()` is a round trip of its own, so boxes read one
after the other come from two moments, and while the page moves (a panel
sliding in, a dialog growing in, a table fitting its columns a frame after it
paints) a gap or an alignment between them is off by however far things moved.
`packages/E2E/SuiteHelpers/Frames.ts`'s `boxesInOneFrame` and
`wordBoxesInOneFrame` read every element or word box in one evaluate. The suite
fails any spec under packages/E2E that compares boxes or edges read across
frames: consecutive declarations/assignments (or a declaration followed by
another box read in a following statement or `if` branch), one statement that
awaits two or more reads, a `Promise.all` over two or more reads, two box,
edge or compound-layout reads without an action in between whose values are
compared, or a loop without actions that compares each iteration's read with a
pre-loop read or carries geometry out of the loop (#10880, #13566, #13636). A
box read is `boundingBox()`, an `evaluate`/`evaluateAll` returning a rect, a
box object, a compound object/array holding boxes (accessing a non-geometry
property on it is ignored), or an absolute position edge number/array, or a
spec's own non-action helper returning one. Every spec is read. A box or edge
read alone or compared only with a constant, two reads separated by an action,
independent compound/edge reads never compared with each other, a boolean, a
string, a translation-invariant gap (`pos - pos`), or a style holding a height
beside colours is left alone.

### `E2EConfigsPinTheirZone.test.js`

A browser that Playwright isn't told a zone for reads dates in the zone of the
machine running it, so a spec that pins "09:30 AM UTC" passes on a runner and
fails on a laptop in another zone. Each `packages/E2E/playwright*.config.ts`
sets `timezoneId` in its top-level `use` to a zone that exists, written out as
a string: Europe/London where a suite reads GMT, UTC elsewhere. A project that
sets its own must name a zone that exists too. The configs whose suites open no
browser through `use` are listed with why: Sharding opens none, and Lighthouse
launches its own (#8724).

### `E2EConfigsReadTheirFixturePorts.test.js`

A focused UI suite's fixture server takes its port from a variable
(`MONITOR_OVERVIEW_FIXTURE_PORT`, with a default), so a second checkout can run
the suite beside the first, but only if the suite's config waits on and browses
the same port. Eight configs wrote the default into `use.baseURL` and
`webServer.url` instead: with the variable set, Playwright waited on the old
port until its webServer timed out (#13637). For each webServer of each
`packages/E2E/playwright*.config.ts` that runs a fixture server
(`node <file>.js`), every port variable the server reads is read by the config
too, with the server's default, or handed to the server in the webServer's
`env`; and neither that webServer's `url` or `port` nor the config's `baseURL`
writes its port as a number. Nor does a spec under the suite's `testDir`: the
specs of four suites wrote it into the routes that let only the fixture's
requests through, or into the origin a clipboard permission is granted to, and
failed with the variable set. A spec reads the port as its config does, or from
`baseURL`; a default beside a read of the environment or of `baseURL`, or the
base a relative URL is read against, is left alone, and a spec that only quotes
a port as data is listed with why (Lighthouse's `Results.spec.ts`). It reads the
configs, servers and specs with TypeScript's parser. Any config whose fixture
server listens on a port written into it, and reads no variable, must be listed
with why (none today, after Alerts and Pencil Button moved to port variables in
#13645). And no two fixture servers listen on one port by
default, counting each port a server takes from a variable as well as the one
its webServer waits on: a suite run beside another on one machine fails to start
or, outside CI, quietly tests the other's fixture, and `Scripts/RunUiSuites.js`
keeps App Test's suites apart only by the ports their configs wait on, not by a
second one such as Session Replay's recorded site. That site was on 4213, SLO
burn rate's port, and four pairs of suites shared 4223, 4341, 4371 and 4397.
Suites that run one fixture server share its port (Security Operations).

### `E2ENoBreakSpacesFromHelper.test.js`

The product holds a number to its unit with a no-break space (U+00A0): "182
ms". A spec that writes that space by hand (as the character, its escape, or
`String.fromCharCode(0xa0)`) reads like one with a plain space, and specs with
a plain space went red without anyone seeing why. Specs under packages/E2E write
it through `SuiteHelpers/NoBreakSpaces.ts` (`withUnit(182, "ms")`,
`NO_BREAK_SPACE`). The suite fails a spec that writes it by hand, except inside
a function the page runs (the callback of `evaluate`, `evaluateAll`,
`waitForFunction` and the like), which cannot import a module (#8725).

### `CompileWorkflow.test.js`

`.github/workflows/compile.yml` compiles the core packages in four jobs rather
than one each, and is only as strong as a job per package was if each package
sees what it saw alone. The suite pins that: every package under `packages/`
and `packages/App/FeatureSet/` with a `compile` script is compiled, once, after
its own install (and Common's, but for the recorders) in the same job; no job
installs both App and a FeatureSet (resolution from a FeatureSet walks up into
`packages/App/node_modules`); the recorders' job installs neither Common nor
App; MobileApp compiles after Common in its job (its tsconfig maps `Common/*`
to `../Common/build/dist/*`); and every step after a job's first install runs
unless the run was cancelled, so one run reports each package that fails.

### `TestReleaseE2eImages.test.js`

test-release.yaml's e2e jobs run each image's `-amd64` tag, which the amd64
leg of the image's build job pushes, so they need the builds of their stack's
images and no merge: a merge is a few seconds of work behind a runner queue of
its own, and the merges used to stand between the last build and the e2e jobs
(34 to 49 minutes on run 38996994440, 14.0.66's e2e evidence). The suite runs
`Scripts/GHA/build_docker_images.sh` with each build job's own flags for the
amd64 leg, with a fake `docker` on PATH that records every call, and holds the
tag each e2e job boots - the same in every step that names it, the pin step's
included, which it runs - to the tags that leg pushes, for every image of the
job's stack and in the job's edition. It runs each pin step with a
`GITHUB_ENV` file of its own, where the self-hosted job's step turns session
replay on for its later steps, so it runs outside Actions too, and never
writes into the env of the job running it. No step of an e2e job, and no job env,
may name a tag a merge pushes (`<version>-test`, `enterprise-<version>-test`,
`test`, `enterprise-test`), in a run line, an env entry or an action's input:
the job does not wait for the merges, so until they run those tags still name
the previous push's images. It also pins that the merges still run
for every image built, that `test-helm-chart` (which installs the multi-arch
`test` tags) still waits for them, and that nothing in the workflow lets a
failed job end the run green (no `continue-on-error`, no `always()`).

### `TerraformProviderGeneratorTypeCheck.test.js`

`Scripts/TerraformProvider`'s `npm run compile` type-checks the Terraform
provider generator, `Scripts/OpenAPI/GenerateSpec.ts` and the Common sources
they import, with Common's own compiler options (the generator's
`tsconfig.json` extends `packages/Common/tsconfig.json`). No workflow ran it,
and it failed with about 10,700 errors before anyone looked. The suite pins
that `.github/workflows/terraform-provider-generation.yml` runs it in one step,
on every pull request and on main nightly, after installing Common,
`Scripts` and the generator in the same job (what its imports resolve from),
before the provider is generated, with nothing that lets it fail quietly, and
with the generator's unit tests still running when it fails.

### `CodeQlWorkflow.test.js`

`.github/workflows/codeql.yml` is CodeQL's advanced setup, to replace the
default setup configured in the repository settings. The suite pins that it
scans pull requests, nightly and on demand but never a push, analyses the same
languages with the same build modes and default query suite (keeping default
setup's `/language:<lang>` categories for unsharded languages and distinct
`/language:<lang>/shard:<shard>` categories for the parallel JS/TS shards and
Rust parts), lets the other analyses go on when one fails, is never cancelled on
its nightly run by
`Scripts/Release/PrioritizeReleaseRuns.sh` (`KEPT_SCHEDULED_SCANS`), and runs
nothing until the `CODEQL_ADVANCED_SETUP` repository variable is `true` -
GitHub refuses an advanced setup's results while default setup is on.

Those languages are actions, go, javascript-typescript, python and rust. When the
repository gains a language, default setup starts scanning it by itself and
this setup does not, so the suite reads git's index for the files CodeQL reads
as code, by the extensions its documentation lists: default setup keeps a
language only when its analysis succeeds, and an analysis needs such files.
Each language with code must be in the matrix or in the suite's
`LEFT_OUT_LANGUAGES` with the reason: C/C++, C#, Java/Kotlin and Swift, none of
which default setup scanned on 12 October 2026. Each language in the matrix
must have code outside `paths-ignore`, because an analysis that finds none
fails, and a left-out language whose code is gone comes off the list.

JavaScript/TypeScript is split into five disjoint path shards
(`codeql-config-js-*.yml` in `.github/codeql/`) so full-repository scans finish
well inside GitHub-hosted runner limits (#13000): `common` (`packages/Common`
outside `Tests`), `common-tests-ui` (`packages/Common/Tests/UI`),
`common-tests` (`packages/Common/Tests` outside `UI`), `app`
(`packages/App`), and the catch-all `other` (omitting `paths` and excluding
only `packages/Common`, `packages/App` and vendored directories, so new
packages and top-level directories are covered automatically). The suite checks
that every shard config sets only `paths` and `paths-ignore` (preserving the
default query suite, threat model and overlay analysis), uses plain existing
paths, skips every globally ignored vendored directory, leaves no orphan config
files in `.github/codeql/`, partitions every non-vendored file in the
repository with zero gaps and zero overlaps, and keeps every shard non-empty
and within 35% of JS/TS files and lines of code.

Rust is split into four parts by crate (`codeql-config-rust-*.yml`), for memory:
CodeQL's Rust extractor keeps what it has read until the end of a workspace and
has no option that limits it, so all of the code in one job outgrew the runner
(#22122). The suite takes the crates and programs from git's index, checks that
the `members` of `rust/Cargo.toml` and `ee/Rust/Cargo.toml` are the same, and
that each belongs to exactly one part: `domain`, `ai` and `telemetry` name
theirs, and the catch-all `other` reads every crate they do not name, so a crate
added later is scanned. Some crates are read by every part
(`SHARED_RUST_CRATES`), because a part without them finds less and stays green:
the list says for each what CodeQL would not see. The workflow itself fails a
part in which CodeQL has recognised no database query or no value from outside;
the suite runs that step on made-up results. It also checks that the parts leave
out nothing but vendored files, each other's crates and test code - the crates'
`tests` folders by path, and what is behind `#[cfg(test)]` by the extractor's
own option - and that no part holds more lines than its extractor has the memory
for. A part that outgrows that gives crates to another part, or to a new one.

It also pins the base configuration `.github/codeql/codeql-config.yml`: a
`paths-ignore` and nothing else (queries, packs or threat models would change
what default setup analysed), naming only `packages/Common/Static/Vendor`,
the third-party browser assets vendored for offline installs. So that list
cannot grow to hide OneUptime's own code, every directory on it must be a plain
path with a README that says it holds vendored third-party files, names the
configuration, and lists every file in it with its source under `## Contents` -
a file added there without its row fails, as does a row whose file is gone. The
suite also checks that the product code guard
(`packages/Common/Tests/Helpers/CodeScanning.ts`) reads the same list rather
than keeping its own.

### `JestIgnorePatterns.test.js`

Jest matches `testPathIgnorePatterns`, `modulePathIgnorePatterns`,
`transformIgnorePatterns`, `coveragePathIgnorePatterns` and
`watchPathIgnorePatterns` against absolute paths, so an entry written as a
bare name also matches the directories the checkout lives under: with
`"dist"`, a worktree at `.claude/worktrees/distracted-dhawan-5e965a` made
Common's jest find no tests at all, even one named on the command line. The
suite reads every jest config in the repository (`jest.config.*` and
`package.json` `"jest"` blocks) and checks that moving the checkout under
directories whose names merely contain an ignored word changes nothing a
config ignores, that such a directory inside a package is not ignored either,
and that each package's build output, its `node_modules` and App's recorder
suites still are. Write entries as whole path segments: `"/dist/"` for a name
at any depth, `"<rootDir>/build/"` for one directory of the package.

### `OssScannerImage.test.js`

`.oss-scanner/` is OneUptime's enrolment in Anthropic's OSS Scanner, which
builds `.oss-scanner/Dockerfile` from main and studies the image with no
network (`.oss-scanner/README.md`). Nothing else runs those files, so the
suite holds them to the repository:

- every directory with a tracked `package.json` or `go.mod` is installed
  (`npm ci` from its committed lockfile, after every project it links with
  `file:`) and built (its `compile`, or the App's `build-frontends:prod`
  bundles it), or sits on a `# not built: <dir> - <reason>` line; a listed
  directory that is gone fails too;
- every `FROM` is pinned by digest, on the Probe image's Node base (the Node
  major of every `Dockerfile.tpl` and the root `engines`), the ClickHouse
  image `docker-compose.base.yml` runs, its Postgres major, and the Go version
  of the Infrastructure Agent's `go.mod` on the same Debian release;
- the files are committed and not ignored (the repo-wide `**/Dockerfile`
  rule once swallowed a hand-written Dockerfile), and the rendered service
  Dockerfiles still are;
- `Dockerfile.dockerignore` keeps every tracked file, and the Dockerfile stops
  on the paths the root `.dockerignore` leaves out (read with a matcher of
  Docker's own rules);
- `config.env` carries CI's test settings from `packages/Common/test-setup.sh`,
  only settings something reads, and no placeholder secret; the datastores
  listen where it, the dev stack and `start-services.sh` say; ClickHouse runs
  the drop-ins compose mounts; the Probe's browsers and native helpers are
  where the Probe image puts and the Probe loads them; every `/usr/src` path
  the server code hard-codes is linked;
- the threat model has the scanner template's sections, names every compose
  service, boundary and entry point, and every path, link and test file it
  cites exists; `project.yaml` passes the rules of the scanner's
  `tools/validate.py`;
- the scripts parse, pass `shellcheck` when it is installed, and
  `run-in-parallel.sh` and `start-services.sh` are run for real in a scratch
  copy.

The "Ops Config Test" workflow also runs `docker buildx build --check` over
the Dockerfile, through `Scripts/GHA/buildx_check.sh` (the same fallback to
Docker Hub when public.ecr.aws refuses the base images). It does not build the
image: that is about 10 GB, more than a standard runner has to spare, and the
scanner emails security@oneuptime.com when its build fails. `.oss-scanner/README.md` says how to build it locally
with the scanner's own tools.

### `MarketplaceRelease.test.js`

`.github/workflows/marketplace-release.yml` ships OneUptime releases to the
AWS Marketplace, Microsoft Marketplace and Google Cloud Marketplace listings of
self-hosted OneUptime Enterprise. What makes it safe is invisible at runtime,
so the suite pins it:

- it runs once a week, only when `MARKETPLACE_RELEASES` is `enabled`, or by
  hand, where `dry_run` defaults to true;
- it finds the release it ships: the version asked for, or else the newest
  `#.#.#` tag, and that tag's commit (even of an annotated tag). The suite runs
  that step against a repository of its own, and checks it writes nothing but
  those two outputs, whatever is typed in;
- each push job asks its marketplace whether it has the release before it
  pushes anything, and every later step, and the publishing job after it, runs
  only when the marketplace does not have it;
- it holds no secret; `permissions: {}` at the top, `contents: read` for every
  job, and `id-token: write` only for the jobs that sign in to a cloud;
- every job that publishes (adds an AWS version, changes or publishes the
  Microsoft offer) runs in the `marketplace-publish` environment, so it waits
  for a maintainer; the jobs that only push run in `marketplace-push`; no other
  job runs in an environment. The one-time setup
  (`HelmChart/Marketplace/automation/ci_setup.py`) trusts those two
  environments and nothing else;
- no `${{ }}` in a script: values reach scripts through `env`;
- every edition is built from the chart as it was released, through
  `.github/actions/marketplace-edition` (which pins crane by its sha256), after
  the marketplace chart suite passed; runs are never cancelled halfway;
- every script it runs exists.

### `McpRegistryRelease.test.js`

Each release lists OneUptime Cloud's MCP server in the official MCP Registry
as `com.oneuptime/mcp`: release.yml's `publish-mcp-registry` job runs
`Scripts/MCP/PublishToMcpRegistry.sh` on
`Scripts/MCP/server.json`. The suite runs the script with a
fake `curl` (the registry's answers) and a fake `mcp-publisher` on PATH:

- it publishes a copy of server.json at the release's version, validated,
  after signing in as `oneuptime.com`, the domain whose namespace the entry is
  named in, and leaves the repository's placeholder version alone;
- it skips a version the registry already has, signing in to nothing, as
  `Scripts/NPM/PublishAllPackages.sh` does on npm;
- only a clean 404 is "not published": any other answer, or none, is asked
  again, and when it persists the job fails having published nothing;
- with no key, or no version, it fails before signing in, and it stops at the
  first step the registry refuses.

And it reads the job: it runs after `finalize-github-release`, so only once
the release is published and the three e2e jobs have passed; it reads the key
from the `mcp-registry-publish` environment, which no other job names or
mentions the key in; its permissions are `contents: read`, with no `${{ }}`
in its scripts; and it installs the `mcp-publisher` it pins, checking the
archive's sha256 before unpacking it.

### `InfrastructureAgentPackageManagers.test.js`

Each release puts the infrastructure agent in apt and yum
(packages.oneuptime.com), Homebrew (`OneUptime/homebrew-tap`) and winget
(`microsoft/winget-pkgs`): GoReleaser writes the packages, the cask and the
winget manifests in `infrastructure-agent-build`, and release.yml's three
`publish-infrastructure-agent-*` jobs publish them with
`Scripts/PackageManagers/` (see its README). The suite reads:

- the GoReleaser config: packages versioned as the release, not as
  GoReleaser's snapshot (`14.0.71~SNAPSHOT-<commit>` is what apt used to see),
  under the file names the repository build reads; the cask and the
  manifests downloading this release's assets, and published by GoReleaser
  nowhere;
- the jobs: each runs after `finalize-github-release` (so after the three e2e
  jobs) and only for `release`, in the `package-managers` environment that no
  other job names, with `contents: read`, a timeout and no `${{ }}` in its
  scripts; its first step checks its secrets, every later step runs only when
  they are set, and that step is run here to show a missing secret skips the
  job with a notice rather than failing the release; it hands its script
  exactly the version, files and secrets the script reads, from where the
  artifacts put them; no other job reads its deploy key or token; the
  manifests are an artifact of their own that the release does not attach;
- the scripts: they parse, pass shellcheck where it is installed (CI has
  it), trust only github.com's own host key, and the site is pushed as one
  commit with `--force-with-lease`.

And it runs two of them. `PublishHomebrewCask.sh`, against a local git
repository: the first cask to an empty tap, nothing for a version the tap
has or an older one, a newer version replacing it, and a cask for another
version or a missing key refused before the tap is touched.
`PublishWingetManifests.sh`, against a fake `gh`: the branch made at
winget-pkgs' newest commit in the fork, the three manifests committed as
written, the pull request from the fork (a new package's first, a new
version's after); nothing opened for a version winget-pkgs has or one with a
pull request open; a branch a stopped run left moved, not made again;
`WINGET_FORK_OWNER` honoured; no fork, or a fork of something else, and an
API that keeps failing, each stopping it having written nothing.

The fake's answers about pull requests go through the script's own `--jq`,
a stand-in for Microsoft's CLA bot ignores an agreement posted before it
asks, as the real one did on #456419, and a `sleep` that does not wait keeps
the waits instant. So the suite also holds the script to: the CLA agreement
posted only once the pull request has the `Needs-CLA` label, on one a run
opens or a re-run finds with it; nothing posted when the label does not come
within `WINGET_CLA_WAIT_SECONDS`; success said when the label goes, and a
warning, not a failure, when it stays past `WINGET_CLA_CLEAR_WAIT_SECONDS`;
a label read GitHub fails read again at the next poll; the windows and the
poll interval as set, or 900, 300 and 20 seconds, and refused before anything
is asked when they are not whole seconds; an agreement GitHub refuses tried
four times, then stopping the job with what to comment; the account's open
pull requests for older versions closed with a comment naming the new one,
on a run or a re-run, and newer versions', other accounts', other packages'
and closed ones left alone; one it cannot list, close or comment on a
warning, after asking once more, not a failure; and the winget job's timeout
outlasting the waits.

### `InfrastructureAgentMsi.test.js`

The infrastructure agent's MSI
(`agents/InfrastructureAgent/windows/oneuptime-infrastructure-agent.wxs`, built
by `build-msi.sh` with wixl) is what Intune, Configuration Manager and Group
Policy deploy, and they upgrade by installing the newer MSI over the older
one. It had a fixed ProductCode, so Windows refused every newer version with
error 1638. The suite holds the installer to what upgrading relies on: the
UpgradeCode, component Guid and directory installed agents have; a ProductCode
of each build's own, which `build-msi.sh` makes from the package it built, so
the same commit is the same MSI and any other build has other codes (#11504,
`InfrastructureAgentReproducibleBuild.test.js` builds them); a per-machine
install; a major upgrade that also replaces a build of the same version and
refuses a downgrade; the agent's
service (the one `main.go` registers) stopped by every install and uninstall,
started after an install or upgrade and deleted by an uninstall that is not an
upgrade's, from deferred actions that run as the local system and whose
failures are ignored; every custom action placed by sequence number, since
wixl does not place one After or Before a standard action; `build-msi.sh`
building both MSIs from that one file, each as an x64 package (wixl builds no
ARM64 package, and as an x86 one the arm64 program landed in the 32-bit
Program Files); and the "Infrastructure Agent MSI Test"
workflow running on every change to the agent, on Windows x64 and Windows on
Arm, where `windows/test-msi-upgrade.ps1` installs, upgrades over the running
agent, downgrades and uninstalls two versions for real.

### `package-repository-e2e.sh`

Not part of `npm test`; needs docker and the distributions' package mirrors.
The "Ops Config Test" workflow runs it on every PR. It publishes two releases
of a stand-in agent package, built by nfpm as GoReleaser builds the real one,
with the real `PublishPackageRepository.sh` and `BuildPackageRepository.sh`
on Ubuntu 24.04 (the release runner's), into a local stand-in for
`OneUptime/packages`, and serves what was pushed over HTTP. Then it runs the
apt and dnf commands of the Server / VM Monitor docs page as written, with
only `https://packages.oneuptime.com` swapped, under a root umask of 077:

- apt on Ubuntu verifies `InRelease` against `gpg.key`, fetches the indexes
  by hash, installs the newest version, downgrades and upgrades, and refuses
  the repository when `gpg.key` is another key;
- dnf on Rocky Linux 8 (RHEL 8's rpm) checks the metadata's and each
  package's signature, installs, downgrades and upgrades;
- the publish reads the key with its newlines written as `\n`, as the secret
  holds it; creates the site in an empty repository; pushes nothing for a
  version the site has; and replaces the site's one commit with another, with
  no parent, for the next release.

Run it with `bash Tests/Ops/package-repository-e2e.sh`; `--apt-image`,
`--dnf-image`, `--builder-image` and `--server-image` swap the images (for
example for `mirror.gcr.io/library/...` when public.ecr.aws refuses).

### `ChatGPTPluginPackage.test.js`

`npm run build-chatgpt-plugin` (`Scripts/MCP/BuildChatGPTPlugin.sh`) builds
the ZIP OneUptime uploads to the ChatGPT plugin directory from
`Scripts/MCP/ChatGPTPlugin`. The suite runs the script and reads the ZIP back:
every file of the package but its README, at the root of the archive, byte for
byte; a rebuild replaces an earlier ZIP instead of adding to it; and a relative
output path lands where the command was typed, through npm (`INIT_CWD`) as well
as bash. It needs `zip` and `unzip`: without them the ZIP checks are skipped
with the reason logged, except in CI, where they fail.

It also holds what the listing says to what a person gets: each line under
"What you can do" names the tools that keep it, and each of them is one the
server shows ChatGPT (`CORE_TOOL_NAMES` in `rust/crates/ou-mcp/src/toolsets.rs`).

### `CodingAgentPluginPackage.test.js`

`npm run build-coding-agent-plugin` (`Scripts/MCP/BuildCodingAgentPlugin.js`)
builds the folder OneUptime publishes as its plugin for coding agents, from
`Scripts/MCP/CodingAgentPlugin` and the ChatGPT package's
listing. The suite runs the script and reads the folder back: the three
manifests, both server files, the README, the licence, the icon and every
skill, and nothing else, each copied byte for byte. A rebuild replaces an
earlier build but keeps a clone's `.git`. A folder that is neither empty nor an
earlier build is refused and left as it was. Every manifest carries the
repository's `VERSION`, or the version `--version` names, and a version that is
not major.minor.patch is refused. A relative output path lands where the
command was typed, through npm (`INIT_CWD`) as well as node. The tools and the
arguments its skills name are held to the server by
`rust/crates/ou-mcp/tests/integration/published_skills.rs`.

### `CodingAgentPluginRelease.test.js`

`release.yml`'s `publish-coding-agent-plugin` job runs
`Scripts/MCP/PublishCodingAgentPlugin.sh` once the GitHub release is published,
and the script publishes the plugin to its own repository. The suite reads the
job: it runs only for `release`, after the e2e jobs, in its own environment,
reads its deploy key there and nowhere else, and is skipped with a notice while
the key is not set. It runs the script against a bare repository on disk. The
first publish writes the whole plugin at the release's version. A release that
would change only the version pushes nothing. A release that changes the plugin
pushes one commit at its version, putting back what was changed by hand. A
repository at a newer version is left alone, and one that holds something else
is refused. Without a version or a key, nothing is touched.

### `agent-ebpf-e2e/`

Not part of `npm test`: it installs the Kubernetes agent chart on a throwaway
KinD (or k3s) cluster, where OBI and the eBPF profiler load real eBPF
programs, drives an instrumented Node.js app and checks what reaches a stand-in
for OneUptime. It needs docker, kind, kubectl, helm and python3, and runs in
its own workflow, "Kubernetes Agent eBPF E2E", when the chart changes. Its
analyzer's unit tests need only python3 and run in "Ops Config Test" on every
PR:

```sh
python3 -m unittest discover -s Tests/Ops/agent-ebpf-e2e/tests -v
```

See [its README](agent-ebpf-e2e/README.md) for what it checks and how to run it.

### `OpenStackServicesRig.test.js`

The rig for the services a cloud may not run (`record-services` in `test.openstack-e2e.yaml`, and `openstack-e2e/services-*.sh`), checked without a DevStack, because one takes half an hour to deploy on shared runners. It pins that the job runs only when asked and that a filtered-out entry skips every step. It runs each group's script start to finish with every wait answered and every command line stubbed, which proves no state but finds what `set -u` or a typo would otherwise find an hour into a run, and that a scene going wrong costs only itself. It runs `record.sh` against a stub of each service, for the reads each one has and the names the importer keeps, and `import-services-recording.py` on a recording written in the test, for what it keeps, what it scrubs, and the fixtures it must never touch.

### `openstack-e2e/`

Not part of `npm test`: it deploys a real OpenStack with DevStack, builds a known
estate on it, breaks it in the ways that page operators and records what its APIs
and openstack-exporter answer, for the OpenStack product's tests to replay. It
needs a machine it can give over to DevStack, and runs in its own workflow,
"OpenStack E2E", by hand, once a week, and when the agent or the rig changes.
`OpenStackAgentConfig.test.js` (in `npm test`) checks its scripts parse, and the
agent's files.

See [its README](openstack-e2e/README.md) for what it records and how to use it.

## Utils

`Utils/DockerfileTemplate.js` renders a `Dockerfile.tpl` for production or
development and splits a Dockerfile into its stages. It understands only the
one `if`/`else`/`end` block the templates use, plus, when the caller answers
`file.Exists`, the optional `{{- if file.Exists "..." }}` blocks (with Go's
whitespace trimming). It throws on anything else. It also finds every
`Dockerfile.tpl` the way `configure.sh` does.

`Utils/DockerfileContext.js` parses `COPY`/`ADD` (shell and JSON forms) and
`RUN --mount`, and reports every way a stage can take `ee/` from the build
context or from a stage that holds it.

`Utils/ReleaseWorkflow.js` reads the image-release workflows: a job's needs
(directly and transitively), the command lines of its steps (backslash
continuations joined), the flags of its `build_docker_images.sh` and
`merge_docker_manifests.sh` calls, which Dockerfiles it builds and warms, the
images whose release tags `push-release-tags` moves (`releaseTagImages`) and
whether a job retags an image (`retagsImage`), and a bash array out of a
script. `KubernetesAiAgentRelease.test.js` keeps its own
copies of these helpers as written; new image release tests use this module.

`Utils/CiScripts.js` reads what the workflows run of the repository's npm
scripts: each step's, with the folder it runs in (its own, a `cd`'s, or the one
a container works in when the checkout is mounted into it), what a script runs
in turn, and the jest command lines.

`Utils/WorkflowExpression.js` evaluates a workflow's `${{ }}` expressions for
one run. `evaluateExpressions` writes out a string, for the suites that work
out a concurrency group: context paths and `||` only. `stepRuns` says whether
a step's `if` lets it run, and `playJob` plays a whole job's steps through
theirs, given which steps fail: the status functions (with the `success() &&`
an `if` that calls none of them gets), `!`, `&&`, `||`, `==`, `!=`,
parentheses, literals and context paths such as `steps.<id>.outcome`. A
missing path reads as null, as on GitHub. It throws on anything else rather
than misread it; `WorkflowExpression.test.js` holds it to GitHub's rules.

`Utils/ContainerAgentCpuBehaviour.js` is the node half of
`container-agent-cpu-utilization-behaviour.sh`: it writes the collector configs
and OTLP payloads that script runs, reads what the file exporter wrote (a line
still being written is left for the next read) and checks it.

`Utils/Xml.js` is a small strict XML parser. The repo root has no XML parser
installed and these tests intentionally add no dependency; it exists so both
sides of the ClickHouse cross-check are parsed identically rather than compared
with regexes.
