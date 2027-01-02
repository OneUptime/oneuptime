# Releases, Upgrade Notes & Dependencies

## Releases

We release frequently, sometimes several times a day. Within a major version,
upgrading to the latest release is usually safe: read the
[release notes](https://github.com/OneUptime/oneuptime/releases) of the
releases in between, where breaking changes are documented. **Take major
versions one at a time** (17 → 18 → 19, never 17 → 19): each one's
migrations are written against the state the one before it leaves, and
`helm upgrade` and the migration Job refuse a skip. Before each one, do what
[its notes](#major-versions) ask.

Breaking changes ship in minor releases too. Read the release notes for the
releases in between, or check the edition label and OneUptime Health in the
Admin Dashboard before upgrading.

See [Installation & Upgrades](installation.md#upgrading) for the upgrade command.

## Major versions

What each major version asks of a Helm install, newest first. Its section of
the [upgrade guide](https://oneuptime.com/docs/installation/upgrading) has
the rest: why, Docker Compose's steps, and what changes for everyone.

- **[18 → 19](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-18-19)** —
  Change the command with which your backup jobs and Velero's hook report to
  OneUptime (`oneuptime backup-check-in`). Check that any connection pooler
  in front of `externalPostgres.host` keeps prepared statements, and set
  `externalPostgres.direct` if it runs in transaction mode. Let probes in by
  their new `User-Agent` (`OneUptime-Probe/<version>`), and make host-mounted
  probe files readable by user `65532`. Compare daily ingestion budgets with
  **Telemetry Usage** in the Admin Dashboard: they count what is stored now,
  no longer what arrives. Replace alerts on Node.js-only metrics, and see the
  19.0.0 notes below.
- **[17 → 18](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-17-18)** —
  If a synthetic monitor checks an app inside your network, set
  `probes.<key>.allowPrivateNetworkMonitors: true` on the probe that runs it.
  Change an OpenID Connect provider that says addresses are not verified.
  Give the API keys, Terraform configurations and workflows that write
  runbooks, code repositories, Runners or the project's secrets the
  permissions these take now.
- **[16 → 17](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-16-17)** —
  Nothing in your values. API scripts move a row with its move request
  instead of writing its `order`, and add one in the middle of a list by
  creating it, then moving it.
- **[15 → 16](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-15-16)** —
  Upgrade the Terraform provider with the server, and update your Runners.
  Replace every server of 15 soon, and roll back only within a day: the
  guide says what a rollback after that, or from 16.0.0, costs.
- **[14 → 15](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-14-15)** —
  Copy the master API key first if you read it from the Admin Dashboard.
  Upgrade the Terraform provider with the server. Behind a proxy, let it
  reach your identity provider, calendars, MCP servers and backup storage.
  Replace every server of 14 soon: rolled back, 14 cannot read the
  credentials 15 encrypts.
- **[13 → 14](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-13-14)** —
  Pick an edition with `image.type`, and activate a license on the
  Enterprise Edition. AI code fixes move to the global Runner: keep it on,
  and move `runner.keda` to `globalRunner.keda`. Re-save IPv6 Ping, Port and
  SSL monitors. See the 14.0.0 entry below.
- **[12 → 13](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-12-13)** —
  Usually nothing: Redis becomes Valkey, and your `redis:` and
  `externalRedis:` values keep working until you rename them. Update
  anything keyed on the `<release>-redis` names. Using a cache of your own?
  Read
  [If you run your own cache](https://oneuptime.com/docs/installation/upgrading#if-you-run-your-own-cache).
  See the 13.0.0 entry below.
- **[11 → 12](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-11-12)** —
  Rename `aiAgent:` to `runner:` in your values: the chart refuses the old
  block. Redeploy Runbook Agents as Runners, and re-grant Runner
  permissions that API keys held directly. See the 12.0.0 entry below.
- **[10 → 11](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-10-11)** —
  SCIM and team compliance settings need the Enterprise Edition. To keep
  your telemetry history, rename the old ClickHouse tables before you
  upgrade.
- **[9 → 10](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-9-10)** —
  Nothing.
- **[8 → 9](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-8-9)** —
  Remove `oneuptimeIngress` overrides from your values. See the 9.0.0 entry
  below.
- **[7 → 8](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-7-8)** —
  Move to the new values structure for Postgres, Redis and ClickHouse. Back
  up first.

## Upgrade notes

- **Unreleased (after 19.1.0)** — **On GKE, a probe needs
  `probes.<key>.allowPrivateNetworkMonitors: true` for synthetic monitors of
  services in its own cluster.** GKE gives these services addresses that look
  public, so synthetic monitors reached them without the switch. The probe now
  refuses them, as it does for website and API monitors, and the monitors go
  offline. Set it on the probe that runs them before you upgrade.
- **19.1.0** — **The scheduled doctor sees your cluster
  again, so OneUptime Health may list findings on the first day.** Since 18.5.0
  the chart's doctor CronJob has never reached the Kubernetes API from inside
  its pod: every run ended as `Complete`, and "Seen from the cluster" had
  nothing to fix, whatever was wrong. What it lists now may have been there for
  a while: a pod that keeps crashing or never gets ready, a rollout that
  stalled, a volume claim that never bound. Master admins are told once of each
  finding to fix. From now on a run that can check nothing says so: its Job
  fails, and OneUptime Health lists why, and what the doctor needs. There is
  nothing to do for the upgrade. See
  [The scheduled doctor](troubleshooting.md#the-scheduled-doctor).
- **19.1.0** — **The heartbeat's URL is kept in a Secret.**
  `selfMonitoring.heartbeatUrl` holds the key of the monitor it calls, and
  whoever could read OneUptime's Deployments could read it there. The chart now
  keeps it in the Secret `<release>-integrations`, with nothing to set, or reads
  it from a Secret of yours. See [Heartbeat](configuration.md#heartbeat).
- **19.1.0** — **The chart's containers run with the least
  rights, with nothing to set.** OneUptime's services, nginx, PgBouncer and
  Valkey run as a user of their own, never as root, with no capabilities, no
  privilege escalation, the `RuntimeDefault` seccomp profile and no token for
  the Kubernetes API. The services, nginx, PgBouncer and the probe have a
  read-only root file system. PostgreSQL and ClickHouse still start as root, to
  give their volume to their user, and keep only the capabilities that takes.
  The upgrade restarts each pod once, the databases' too, on the volumes they
  have. A context you set yourself wins, key by key. There is something to do
  only if you added something of your own to these pods: for a script that
  writes into the image, set
  `<service>.containerSecurityContext.readOnlyRootFilesystem: false`; for a
  sidecar that reads the service account's token, set
  `automountServiceAccountToken: true`. On OpenShift nothing changes without
  `platform.preset: openshift`, and `platform.preset: none` brings back the pods
  of earlier releases. See
  [What each container may do](configuration.md#what-each-container-may-do).
- **19.1.0** — **The probe runs without raw sockets.** Its
  container no longer adds the `NET_RAW` capability, so a namespace that enforces
  Pod Security `baseline` takes every pod of the chart. Every monitor and network
  scan works as before. Under `platform.preset: restricted` the chart now refuses a
  capability your values add to a container, other than `NET_BIND_SERVICE`, and
  names the value: Kubernetes took no pod with it. New: a probe can run in a
  namespace or a cluster of its own (`probes.<key>.oneuptimeUrl`). See
  [A probe in a namespace of its own](configuration.md#a-probe-in-a-namespace-of-its-own).
- **19.1.0** — **The probe's image has only the programs the
  probe starts.** It no longer has a shell, a package manager, `dig`, `nslookup`,
  `kinit` or `klist`, so your vulnerability scanner stops listing what these
  bring. Every check works as before. There is something to do only if you run
  commands in a probe's pod: `oneuptime lookup` takes the place of `nslookup`, and
  `kubectl debug` gives you a shell. See
  [Test from inside the probe](https://oneuptime.com/docs/probe/custom-probe#test-from-inside-the-probe).
- **19.1.0** — **Synthetic monitors run in newer browsers.**
  They get Chromium 161 and Firefox 162, with the security fixes since
  September, and Playwright 1.66 instead of 1.63. Your scripts go on as they
  are, unless one relies on something Playwright does differently now:
  - `fill()`, `clear()` and `selectOption()` wait while their field is `inert`,
    and fail when it stays so. `fill()` used to go on without filling it in.
  - What is inside a hidden `<iframe>` counts as hidden.
  - `getByRole("option", { name })` goes by the option's `label`, if it has one.
  - `page.context().cookies(url)` returns only the cookies the browser would
    send to that address: none of `example.com` alone for `app.example.com`, and
    none of `/api` for `/apiv2`.
  - `ariaSnapshot()` marks a required field with `[required]`.
- **19.1.0** — **ClickHouse moves to 26.8, a version with
  long-term support.** The chart's own ClickHouse, the Altinity operator's and
  ClickHouse Keeper run `26.8.80.15`, where they ran `26.7.38.18`: ClickHouse
  fixes 26.8 for a year, and stopped fixing 26.7 in October. There is nothing
  to set. The upgrade restarts ClickHouse once, on the volume it has, and
  `helm rollback` takes it back to 26.7 on the same data. An image you set
  yourself stays. **If you are moving to the Altinity operator**
  (`clickhouseOperator.altinity.migrateFrom`), finish that move before you
  upgrade: its last step refuses another image. Three things look different:
  - ClickHouse lets the queries that run end before it stops, for up to three
    quarters of its `terminationGracePeriodSeconds`, 90 of 120 seconds.
    `shutdown_wait_unfinished` in `clickhouse.configuration`, or in
    `clickhouseOperator.altinity.settings`, sets another time.
  - Its own metrics for each CPU core, disk and network interface have new
    names, in `system.asynchronous_metrics` and on its Prometheus endpoint.
    `asynchronous_metrics_key_values_mode` set to `legacy_names` in the same
    place keeps the old ones.
  - Replicas may log `CHECKSUM_DOESNT_MATCH` while they run different versions:
    one takes a merged part from the other, and nothing is lost. It ends with
    the upgrade.
- **19.0.0** — **Metrics that only Node.js has are gone.**
  OneUptime no longer runs on Node.js, so its metrics no longer include
  `process_runtime_nodejs_memory_heap_*`,
  `process_runtime_nodejs_memory_external`,
  `process_runtime_nodejs_memory_array_buffers`,
  `process_runtime_nodejs_gc_duration_*`,
  `process_runtime_nodejs_active_resources`,
  `oneuptime_process_uncaught_exception_*` and
  `oneuptime_process_unhandled_rejection_*`. A Prometheus rule of your own on
  one of them never fires again: watch `process_runtime_nodejs_memory_rss`
  against the container's memory limit instead. If you imported the chart's
  Grafana dashboard by hand, import it again. The chart's own rules and the
  other metrics are as they were.
- **19.0.0** — **A probe's synthetic monitors run in a
  container of their own.** Each pod of a probe has a second container,
  `browser-runner`, for their browsers. Its memory limit decides how many
  synthetic checks run at once, no longer the probe's: 4Gi for two at once
  where you set nothing, or what your `scale` profile gives it. **If you raised
  the memory limit in `probes.<key>.resources` to run more of them**, it counts
  for both containers and as many run as before; set
  `probes.<key>.browserRunner.resources` to give each its own. With `scale:
  medium` and up the two together request what the probe did before. Without a
  profile, and with `small`, each pod requests 100m CPU and 256Mi memory more.
  A `ResourceQuota` on limits has to hold the limits of both. See
  [Resources](configuration.md#resources).
- **19.0.0** — **A probe runs as user `65532`, no longer as
  root.** It still reads the files you give it from a Secret or a ConfigMap, a
  Kerberos ticket with `defaultMode: 0400` too: the chart sets the `fsGroup` of
  its pod to that user's group. A file from the node (`hostPath`) has to be
  readable by that user before you upgrade. If a monitor signs in to SQL Server
  with Windows Integrated Authentication, set `KRB5_CLIENT_KTNAME` to the path
  of the keytab, or `KRB5CCNAME` to that of the ticket, in the probe's
  `extraEnv`: the probe no longer looks at `/tmp/krb5cc_0`, where root's ticket
  is. Until it finds one that it may read, the checks fail and the monitor goes
  offline. See
  [Windows Integrated Authentication](https://oneuptime.com/docs/monitor/sql-monitor#windows-integrated-authentication).
  `SQL_SERVER_ODBC_DRIVER` sets nothing any more.
- **19.0.0** — **Backups report to OneUptime with another
  command.** The image has no Node.js any more. If your backup jobs tell
  OneUptime how a backup went, change `node scripts/backup-check-in.js` to
  `oneuptime backup-check-in` in them right after the upgrade. What follows it
  stays as it is. In Velero's hook, change `node` and
  `/usr/src/app/scripts/backup-check-in.js` to `/usr/local/bin/oneuptime` and
  `backup-check-in`. Until then such a job fails, though the backup was made,
  with `exec: "node": executable file not found in $PATH` in its log, Velero
  says nothing, and after 7 days the Backups item calls your backups out of
  date. The chart's own report of CloudNativePG's backups needs nothing. See
  [Tell OneUptime about your backups](https://oneuptime.com/docs/installation/kubernetes#tell-oneuptime-about-your-backups).
- **19.0.0** — **Website and API monitors name themselves
  `OneUptime-Probe`.** Their requests carry the `User-Agent`
  `OneUptime-Probe/<version>`, such as `OneUptime-Probe/19.0.0`, where they
  carried `axios/1.20.0`. A firewall or a bot filter that lets the probes in
  by the old name turns their checks away once the probe is updated, and the
  monitors go offline: let `OneUptime-Probe` in before you upgrade. An API
  monitor that sets a `User-Agent` header of its own goes on sending that.
- **19.0.0** — **Values that set nothing any more are
  named.** The Rust server reads a setting only where it still changes
  something, so these values are gone from `values.yaml`, and no pod gets them:
  `sessionReplay.inlineStagingMaxBytes` and `sessionReplay.workerConcurrency`;
  `telemetryFanInMaxBatchRowsSessionReplay`, `telemetryFanInMaxPendingRows` and
  `telemetryFanInRetryMaxAttempts` under `app`, `worker` and `telemetryWriter`;
  `testServer.disableTelemetryCollection`; the `enableProfiling` of each
  service and each probe, as none of them has a profiler;
  `telemetry.projectQueueLimit`; and `inboundEmail.provider`.
  `values.schema.json` still
  takes them, so your values file renders as before. When it sets one to a
  value of your own, not the one a release shipped, the chart's notes and
  OneUptime Health name it, with why, and so do they an `extraEnv` entry that
  sets a setting nothing reads. The settings reference lists each one
  ([settings OneUptime no longer reads](https://oneuptime.com/docs/self-hosted/settings-reference#settings-oneuptime-no-longer-reads)).
  Delete them from your values when you like.
- **19.0.0** — **A connection pooler of your own has to keep
  prepared statements.** With `externalPostgres.host` at a PgBouncer in
  transaction mode, or at a provider's pooled endpoint, OneUptime starts only
  when it keeps them: PgBouncer does from 1.21 on with
  `max_prepared_statements` above 0, which is 200 by default from 1.24 on, and
  0 before. Node.js ran behind one that keeps none. Set it before you upgrade,
  or point `externalPostgres.host` at PostgreSQL itself. Until then the new
  pods are not ready, their log names what to set, and the old ones serve. The
  chart's own PgBouncer keeps them. Set `externalPostgres.direct.host` and
  `.port` to PostgreSQL's own address as well: OneUptime hears there of new
  background jobs, and without it each starts up to 10 seconds late. See
  [Connection pooling with PgBouncer](../../../Docs/Postgres.md#connection-pooling-with-pgbouncer-optional).
- **19.0.0** — **The migrate Job names a datastore's
  certificate that OneUptime refuses, before it migrates anything.** With TLS
  to a PostgreSQL, Valkey or ClickHouse of your own (`externalPostgres.ssl`,
  `externalValkey.tls`, `externalClickhouse.tls`), the Job asks each of them
  first. When OneUptime refuses a certificate, the Job stops, its log says what
  is wrong and which value to change, and the old pods serve. The certificates
  that Node.js took are taken, with three exceptions. A CA in a `BEGIN TRUSTED
  CERTIFICATE` block is no longer read: write it anew, with `openssl x509 -in
  old.pem -out new.pem`. A certificate for `localhost` is not taken for a
  PostgreSQL that `externalPostgres.host` names by its IP address: make one
  that names the address. And a CA that may sign only for certain names
  (`nameConstraints`) is held to them whatever way the certificate names the
  datastore: make one that may sign for it. See
  [TLS to a database of yours](databases.md#tls-to-a-database-of-yours).
- **19.0.0** — **The gateway scales on CPU alone.** With
  autoscaling on, its pods scaled on memory too, at 80% of what they request.
  What nginx holds depends on the cores of its node more than on its visitors,
  so without a `scale` profile, on nodes of 16 cores or more, the gateway ran
  as many pods as `autoscaling.maxReplicas` allows with nobody to serve. After
  the upgrade it runs what its traffic needs. To scale it on memory as well, set
  `nginx.autoscaling.targetMemoryUtilizationPercentage`: the target of the
  global `autoscaling` block no longer reaches it. See
  [Scaling the gateway on memory](configuration.md#scaling-the-gateway-on-memory).
- **19.0.0** — **The telemetry writer tier takes telemetry
  again.** Where it runs (`medium`, `large` and `petabyte`, or
  `telemetryWriter.enabled: true`), the app, ingest and worker pods post the
  telemetry they take in to it, as Node.js did, instead of inserting it into
  ClickHouse themselves, so ClickHouse's inserts stay at the tier's count
  however far they scale. Up to now its pods took no traffic. A post the tier does not
  take stays on the sender's disk and is sent again.
- **19.0.0** — **The queue Valkey is gone.** OneUptime keeps
  its job queues in PostgreSQL, so a scale profile from `medium` up and
  `highAvailability` no longer run `<release>-valkey-queue`, and `valkey.queue`
  and `externalValkey.queue` do nothing: the chart's notes name them while they
  are set. `helm upgrade` removes its pod and leaves its volume,
  `data-<release>-valkey-queue-0`, and its Secret, `<release>-valkey-queue`.
  Drain BullMQ first, as the next note says, as the jobs waiting in it are not
  read again, then delete both when you like. A new install on `medium`
  requests 0.25 CPUs and 1 GiB less, on `large` 1 CPU and 16 GiB, and on
  `petabyte` 2 CPUs and 32 GiB.
- **19.0.0** — **When you upgrade from 18.7 or older, let its
  workers empty their queues first.** Those releases ran on Node.js and kept
  their jobs in Valkey (BullMQ); OneUptime now keeps them in PostgreSQL. This
  shows whether the queues are empty:

  ```bash
  kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli EVAL 'local left = {} for _, meta in ipairs(redis.call("KEYS", "bull:*:meta")) do local q = meta:sub(1, -5) local jobs = redis.call("LLEN", q.."wait") + redis.call("LLEN", q.."active") + redis.call("LLEN", q.."paused") + redis.call("ZCARD", q.."prioritized") + redis.call("ZCARD", q.."delayed") - redis.call("ZCARD", q.."repeat") if jobs > 0 then left[#left + 1] = q:sub(6, -2).." "..jobs end end return left' 0
  ```

  It lists each queue that still holds jobs, with how many, and nothing once all
  are empty. With `scale: medium` or more, `highAvailability` or
  `valkey.queue.enabled`, ask `my-oneuptime-valkey-queue-0` instead; with a
  Valkey of your own, run `valkey-cli` against it. As soon as it lists nothing,
  run `helm upgrade`.

  The new release finishes by itself what was still to be done for the
  incidents, alerts, episodes and maintenance events of the day before, such as
  paging. It also goes on with the telemetry and workflow runs still queued in
  `<release>-valkey`, or in the Valkey `externalValkey.host` names. Jobs left in
  any other queue, or in a queue Valkey (`<release>-valkey-queue`, or your own
  in `externalValkey.queue`), are not run.

  While `helm upgrade` replaces the pods one by one, servers of both releases
  run. A new server that finds Node.js workers in Valkey leaves the scheduled
  jobs to them, so none runs twice, and takes them over within seconds once
  those have stopped. It logs both. After 15 minutes it no longer waits: where a
  rollout is stuck for longer, each scheduled workflow runs twice until the old
  pods are gone, and OneUptime Health names them ("Mixed versions"). The chart's
  notes print the command that lists the pods. Where the queues have a Valkey
  outside the chart to themselves (`externalValkey.queue.host`), the new servers
  do not see the old ones: set `deployment.updateStrategy.type: Recreate` for
  this upgrade only. Each Deployment then stops its old pods before it starts
  new ones, and OneUptime is away meanwhile.
- **19.0.0** — **The `nodeMaxHeapMb` values are gone.**
  OneUptime's services run no Node.js any more, so the chart sets
  `NODE_MAX_HEAP_MB` on no pod, the 16 GiB pods of `petabyte` included, and
  `app`, `worker`, `criticalWorker`, `telemetryWriter`, `ingest`, `home`,
  `nginx`, each probe's and `globalRunner`'s `nodeMaxHeapMb` do nothing: the
  chart's notes name one while it is set. A pod's memory limit
  (`resources.limits.memory`) is what caps the memory it uses.
- **18.5.0** — **A new install checks PostgreSQL's
  certificate when you give a CA, too.** With `externalPostgres.ssl.verify`
  empty and a CA, client certificate or key given, `helm install` now checks
  the certificate, and PgBouncer connects with `verify-full`, where both
  accepted any certificate. An install that runs already keeps what it does,
  so this upgrade cuts off none whose certificate does not pass: one that
  connected without checking goes on doing so, and `helm upgrade`, the
  chart's findings and OneUptime Health warn until you set `verify: true`.
  Before you set it, check that the certificate passes: signed by your CA, or
  a public one, for `externalPostgres.host`. If it does not, OneUptime does
  not connect, and its pods and the migrate Job log why; `verify: false`
  connects as before. The chart keeps the ConfigMap
  `<release>-external-postgres-tls` while the certificate is checked, so an
  install that checks goes on checking. `helm template` (Argo CD) cannot tell
  a new install from an old one, so with a CA it checks only when `verify`
  says so: set it. On Docker Compose, `config.example.env` ships
  `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, and `npm run update` moves a
  `config.env` still at `false` only where it reaches PostgreSQL without TLS.
  See [Check PostgreSQL's certificate](databases.md#check-postgresqls-certificate).
- **18.5.0** — **PostgreSQL checks the version of its data
  before it starts.** An install that began on `postgres:latest`
  (8.0.5124 until 18.1.0) holds the data of PostgreSQL 17 or 18, which the
  pinned 15 cannot run, and its pod crash-looped after the upgrade. Now an
  init container, `check-data-version`, stops the pod in `Init:Error` first,
  with the `postgresql.image.tag` to set, and leaves the data as it was. With
  CloudNativePG, `helm upgrade` refuses a `postgresOperator.cnpg.imageName` of
  an older major version than the cluster runs, names the image to keep, and
  changes nothing. Keep the data's major version before you upgrade, as
  [PostgreSQL on Helm before 18.1.0](https://oneuptime.com/docs/installation/upgrading#postgresql-on-helm-before-1810)
  says.
- **18.5.0** — **PgBouncer presents your PostgreSQL's
  client certificate.** With `externalPostgres.ssl.cert` and `key` (or
  `existingSecret`'s `certKey` and `keyKey`), PgBouncer in front of
  PostgreSQL now presents them to a server that asks for one, where such a
  server turned it away and only the migrate Job connected. See
  [TLS to a database of yours](databases.md#tls-to-a-database-of-yours).
- **18.5.0** — On an install that runs ClickHouse Keeper
  (with `clickhouseOperator.altinity`) or vLLM, changing `global.storageClass`,
  or Keeper's or vLLM's volume size, no longer fails `helm upgrade` or an Argo
  CD sync with "updates to statefulset spec ... are forbidden". Their
  StatefulSets keep the storage class and size their volumes were created
  with, as the databases' do: a bigger size grows each replica's claim in
  place, and with `gitops: argocd` the `<release>-storage-sync` hook covers
  them too. See [Growing a data volume](databases.md#growing-a-data-volume).

- **18.5.0** — **The bundled ClickHouse restarts once on
  this upgrade**, and with `clickhouseOperator.altinity` its pods and
  ClickHouse Keeper's do. Their pods now carry `appname: oneuptime`, as
  OneUptime's other pods do, so `kubectl get pods -l appname=oneuptime`,
  `kubectl logs -l appname=oneuptime` and `diagnose.sh` (its pod listing, CPU
  and memory against limits, and `--logs`) include them. Only the pods'
  labels change: the StatefulSets' selectors stay as they are. See
  [Errors in the logs](troubleshooting.md#errors-in-the-logs).
- **18.5.0** — **Browser notifications work without keys
  you make.** With `vapid.publicKey` and `vapid.privateKey` empty, as the
  chart ships them, OneUptime makes a VAPID key pair on its first start and
  keeps it in Postgres, the private key encrypted, so people can register
  their browsers for notifications with no `npx web-push` step. A pair set in
  your values keeps winning. `vapid.subject` is now empty by default, which
  means `https://` and `host`, where it was OneUptime's own
  `mailto:support@oneuptime.com`; a subject you set stays. See
  [Web push notifications](configuration.md#web-push-notifications).

- **18.5.0** — ClickHouse's disk tells the master admins
  when it is filling, on every install, **existing ones too**: the upgrade
  turns **Notify on high capacity** (Admin Dashboard > OneUptime Health >
  ClickHouse) on where it was off, since OneUptime cannot tell an install
  whose admin turned it off from one whose admin never saved the page. Master
  admins get an email when a ClickHouse disk reaches the page's threshold
  (80% unless changed), another at 90%, and an outage notification by push
  and SMS at 90%. They also get the email when a disk is forecast to fill
  within 14 days, however full it is, and the second one within 3 days;
  OneUptime Health > Capacity shows each limit's last 30 days and when it
  runs out. To stay unnotified, turn the switch off again after the
  upgrade; the disk still shows on OneUptime Health > Capacity. Automatic
  pruning stays off. The new `clickhouseCapacity` values set both for a
  **new** install
  ([Configuration](configuration.md#clickhouse-disk)); on an existing one they
  change nothing: use the page.

- **18.5.0** — **`profiles/small.yaml` and
  `profiles/production.yaml` are gone: `scale` alone sizes the chart.** The
  two values files sized it with numbers of their own, which drifted from the
  profiles', and `-f profiles/...` worked only from a copy of the chart's
  files, never after `helm repo add`. An upgrade that still passes one stops
  before it changes anything, with `open profiles/production.yaml: no such
  file or directory`, or a 404 for the copy helm-chart.oneuptime.com served.
  Put `scale` in your values instead:
  - For `profiles/small.yaml`, `scale: small`. It runs the same pods at the
    same sizes, each app and worker pod with at most 25 PostgreSQL
    connections rather than 50, and a Valkey memory cap that follows its
    limit (768 MiB rather than 512 MB). A new install's ClickHouse volume is
    50Gi; an existing one keeps its size.
  - For `profiles/production.yaml`, `scale: medium`, with two of the file's
    settings that the profile does not make:

    ```yaml
    scale: medium
    valkey:
      master:
        persistence:
          enabled: true
    nginx:
      service:
        externalTrafficPolicy: Local
    ```

    Keep Valkey's volume: an install that ran the file keeps its queues in
    that Valkey, and an upgrade that took the volume away would fail. (A new
    install under `medium` keeps its queues in a Valkey of their own, on a
    volume, so its cache needs none.) Keep `externalTrafficPolicy: Local` if
    OneUptime should see visitors' own addresses. `medium` also adds
    HorizontalPodAutoscalers of 2 to 20 pods for nginx, the app, the workers,
    the critical workers and the probe, which stay at 2 pods without the
    metrics API (metrics-server), larger ClickHouse mark caches (2 GiB and
    512 MiB), and two Valkey I/O threads.

  A copy of either file in your own repository still works, as values of
  your own, but no longer follows the chart. See [Sizing](sizing.md).

- **18.5.0** — **From `scale: medium` up, paging runs on
  pods of its own.** The upgrade
  adds the Deployment `<release>-critical-worker`, two pods at least, which
  take on-call paging and escalations, the probes' results, the telemetry
  monitors' evaluations and new incidents' and alerts' follow-ups, with a
  PodDisruptionBudget, an HPA or, with `keda.enabled`, a KEDA `ScaledObject`
  on those queues' own backlog. The `app` and `worker`
  pods get `WORKER_QUEUES=-critical` and leave those queues to them, so a
  flood of telemetry no longer delays a page. Make room for the new pods (the
  install notes' sizing report counts them), or set
  `criticalWorker.enabled: false` to keep everything on the workers. `small`,
  and installs with no profile, are unchanged. The workers' KEDA trigger now
  counts every queue they take jobs from, where it counted eight of the
  thirteen, so KEDA may run more workers while the others' queues wait. See
  [Critical worker tier](configuration.md#critical-worker-tier).

- **18.5.0** — **Session replay is off unless you turn it
  on.** The chart had no session replay values, so a Helm install ran with
  replay on, while Docker Compose ships it off. Both are off now: recordings
  are the largest table OneUptime writes, and could fill ClickHouse's disk
  before anyone sized it. After this upgrade the recorders on your pages and
  apps are told to stop. **If your projects record sessions**, set
  `sessionReplay.enabledByDefault: true` in your values before you upgrade.
  An `extraEnv` entry that sets `SESSION_REPLAY_ENABLED_BY_DEFAULT` to `true`
  keeps working too.
  The other session replay settings are values now as well, such as
  `sessionReplay.maxBytesPerProjectPerDay`. See
  [Session replay](configuration.md#session-replay).

- **18.5.0** — **An error that OneUptime's code does not
  catch restarts the pod.** The pod used to log it and run on in a state no
  one knew. Now it logs the error with its stack, takes up to 10 seconds to
  finish its jobs and save its data, and exits with code 1. A pod whose queue
  worker stopped taking jobs fails `/status/live`, so Kubernetes restarts it
  too. Setting `EXIT_ON_UNCAUGHT_EXCEPTION` to `"false"` in `extraEnv` kept
  pods running as before, until 19.0.0, whose Rust server does not read it: such
  an error ends the request or the job it happened in, and the pod restarts only
  when it ends a part the pod cannot do without. See
  [Pods that restart after an error in OneUptime's code](troubleshooting.md#pods-that-restart-after-an-error-in-oneuptimes-code).

- **18.5.0** — Each pod that runs OneUptime's code gets
  `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS`, its `terminationGracePeriodSeconds`
  less its preStop sleep and 5 seconds, so these pods restart once on this
  upgrade. A worker pod now finishes a queue job of up to about 75 seconds as
  it stops, where it gave up after 15 and the job ran again minutes later.
  See `deployment.terminationGracePeriodSeconds` in
  [Autoscaling & availability](configuration.md#autoscaling--availability).

- **18.5.0** — **The credentials set in your values move
  out of the pods' spec** into the Secret `<release>-integrations`, which the
  pods read: the integrations' (the GitHub App, Slack, Microsoft Teams, Zoom,
  Google Meet, the sign-in apps, Cloud Connect, the cloud marketplaces,
  Twilio, email, billing), `openTelemetryExporter.headers`, and the secrets of
  web push (`vapid.privateKey`), Let's Encrypt, CAPTCHA, Google Analytics,
  the marketing and inbound email webhooks, Expo, the queue dashboard and the
  e2e cron. With any of them set, the pods that read them restart once on
  this upgrade, and after it whenever one of them changes. `gitHubApp`,
  `billing`, `openTelemetryExporter`, `captcha`, `analytics.googleAnalytics`,
  `marketing.webhook`, `inboundEmail`, `expo`, `queueDashboard` and
  `cronJobs.e2e` take an `existingSecret`, as the others already did. The
  nginx gateway no longer gets the integrations' settings, the CAPTCHA secret
  key, the Google Analytics secret, the VAPID private key, the Expo token, the
  marketing, inbound email and queue dashboard secrets or the Global LLM
  Provider, none of which it reads, so it restarts once in any case. See
  [Integration credentials](configuration.md#integration-credentials).

- **18.5.0** — **The keys set in your values move out of
  the pods' spec too**, into `<release>-secrets`, which the pods read them
  from as they read a key the chart generates: `oneuptimeSecret`,
  `encryptionSecret`, `registerProbeKey`, `globalRunner.key`, each probe's
  `key`, and the secret of ClickHouse's cold tier (`s3.secretAccessKey`,
  `gcs.secretAccessKey`, `azure.connectionString` or `azure.accountKey`). Each
  keeps its value, trimmed as before, and wins over a Secret of yours as
  before. **Where one of them is set, the pods that read it restart once on
  this upgrade**, and after it whenever it changes. With `migrate.hook: true`,
  the migrate Job of an upgrade reads `oneuptimeSecret`, `encryptionSecret` and
  `globalRunner.key` from `<release>-migrate-keys`, a Secret Helm makes just
  before it and deletes once the upgrade's hooks succeed. `helm uninstall`
  leaves `<release>-secrets` in place, as it always did, now with
  `globalRunner.key` and the cold tier's secret in it too. See
  [Application secrets](configuration.md#application-secrets).

- **18.5.0** — **A database's `password` and
  `existingSecret` together are refused.** For `externalPostgres`,
  `externalClickhouse`, `externalValkey` and `externalValkey.queue`, the
  Secret used to win without a word; the upgrade now stops and names the value
  to clear. Clear the inline `password` (`--set externalPostgres.password=""`)
  to keep reading the Secret. `existingSecret.passwordKey` is `password` when
  empty, where the pods used to fail to start. The chart also refuses a
  built-in database turned off without the address of yours
  (`externalPostgres.host`, `externalClickhouse.host`, `externalValkey.host`),
  which left OneUptime looking for hosts named `postgres`, `clickhouse` and
  `redis`, and PgBouncer in front of your PostgreSQL without its `password`
  or `existingSecret`, whose pods waited for ever for a password no Secret
  held. See [Databases](databases.md).

- **18.5.0** — **TLS to a database of yours is on whenever
  `enabled` says so.** With `externalPostgres.ssl.enabled`,
  `externalClickhouse.tls.enabled` or `externalValkey.tls.enabled` and no CA,
  OneUptime used to connect in plaintext; it now connects over TLS and checks
  the certificate against the public CAs Node.js trusts. **If your provider's
  CA is a private one, as Amazon RDS's and Cloud SQL's are, give it** (`ca`, or
  the new `existingSecret`) before you upgrade, or OneUptime will not connect
  (to PostgreSQL, `ssl.verify: false` connects without checking).
  ClickHouse with `tls.enabled` now uses HTTPS even with `isHostHttps: false`,
  so `externalClickhouse.port` must be its HTTPS port. With a CA, PostgreSQL's
  certificate is still not checked unless you set the new
  `externalPostgres.ssl.verify: true`, which PgBouncer follows with
  `verify-full`; `helm install` and OneUptime Health warn until you do. A
  PostgreSQL `host` that is an IP address now has its certificate checked for
  that address, where it was checked for the name `localhost`. See
  [TLS to a database of yours](databases.md#tls-to-a-database-of-yours).

- **18.5.0** — **With Argo CD, set `gitops: argocd`.**
  Argo CD renders the chart with `helm template`, which cannot read the keys
  and database passwords the chart generated back from the cluster, so each
  render made new ones, and the next sync applied them. With `gitops: argocd`
  a hook Job makes them in the cluster and never changes one, the manifest
  holds none, and the migrate Job is an Argo CD `Sync` hook, so a new version
  syncs without annotations of your own. An application that already runs
  keeps the Secrets it has: the hook marks them for Argo CD to keep before
  they leave the manifest. Nothing changes without the setting. See
  [Argo CD and `helm template`](configuration.md#argo-cd-and-helm-template).

- **18.5.0** — **The `metalLb` values create an address
  pool that MetalLB announces** ([MetalLB](configuration.md#metallb)).
  Without `metalLb` values nothing changes. With them:

  - **`metalLb.enabled` turns the pool on**, and `helm upgrade` stops when
    `metalLb.ipAddressPool.addresses` is empty. Before, it only had the
    gateway's Service ask for the pool `<release>-metallb-address-pool`
    without creating it. If you created that pool yourself, set
    `metalLb.enabled: false` before you upgrade, and name your pool in
    `nginx.service.annotations` (`metallb.io/address-pool`); otherwise set
    `metalLb.ipAddressPool.addresses`.
  - **The pool gets an `L2Advertisement`** that announces it and no other
    pool. Before, MetalLB gave the Service an address from the pool but
    answered on it only if an advertisement of yours covered the pool. If
    MetalLB announces your addresses over BGP, set
    `metalLb.ipAddressPool.advertisement: bgp`, or `none` to keep only your
    own advertisements. If the pool holds your nodes' own addresses, set it
    to `none` before you upgrade: with `l2`, the node MetalLB picks would
    answer for another node's address.
  - **The gateway's Service asks for the pool whenever the chart creates
    it**, with `metallb.io/address-pool` as well as
    `metallb.universe.tf/address-pool`. Before,
    `metalLb.ipAddressPool.enabled` alone created the pool without asking
    for it. If MetalLB gave the Service an address from another pool, it
    now gives it one from the chart's pool instead, which changes the
    Service's address.

- **18.5.0** — **`ingress.enabled` now sets up the gateway
  and `trustedProxyHops` for your ingress controller**
  ([Use your own ingress controller](configuration.md#use-your-own-ingress-controller)).
  Without an Ingress nothing changes. With one:

  - **`trustedProxyHops` follows `ingress.className`** while you leave it
    empty, its new default: `2` for `nginx`, `traefik` and `alb`, `3` for
    `gce` and `gce-internal`. Before, it was `1`, and OneUptime saw everyone
    who came through your controller at the controller's address. A values
    file that sets `trustedProxyHops` keeps it.
  - **Another class, or none, needs `trustedProxyHops`**, and so does an
    `ingress.serviceName` of your own: `helm upgrade` stops and says so,
    rather than guess. Set `ingress.className` to your controller's class, or
    `trustedProxyHops` to the number of proxies that add to
    `X-Forwarded-For` (`2` for most controllers).
  - **`helm upgrade` keeps your gateway's `LoadBalancer`** (or `NodePort`),
    because changing its type releases its address. While it does,
    `trustedProxyHops` stays at `1`, and `helm upgrade` prints ACTION
    REQUIRED with how to switch: `nginx.service.type: ClusterIP` once nothing
    uses the gateway's address. `nginx.service.type` is empty by default now,
    and a new install with an Ingress gets an internal gateway.
  - **With Argo CD**, or anything else that deploys with `helm template`, the
    chart cannot see the live Service and renders the gateway as `ClusterIP`,
    which releases its address. Set `nginx.service.type: LoadBalancer` before
    you upgrade if anything still uses it.
  - **The Ingress carries what its class needs**, under your own
    `ingress.annotations`, which win: for `nginx`, request bodies of up to
    50 MB and 300-second timeouts; for `alb` in front of an internal gateway,
    `target-type: ip`; for `gce` and `gce-internal`, the class in the
    `kubernetes.io/ingress.class` annotation GKE reads, instead of
    `spec.ingressClassName`. Its default rule is for `host` without its port,
    or for every name when `host` is an IP address.

- **18.5.0** — With `gitops: argocd`, raising a built-in
  database's disk size or changing its storage class syncs, where it failed
  with "updates to statefulset spec ... are forbidden", and turning
  `postgresOperator.cnpg` or `clickhouseOperator.altinity` on or off while the
  data is on the other side fails the sync with the message `helm upgrade`
  gives. A second `PreSync` hook Job, `<release>-storage-sync`, grows the
  claims, and deletes a database StatefulSet whose volume template changes
  with `--cascade=orphan`, so the sync creates it again: its pod keeps
  running and its claim keeps its data. See
  [Argo CD and `helm template`](configuration.md#argo-cd-and-helm-template).

- **18.5.0** — **A CloudNativePG volume snapshot can be
  restored through the chart.** `postgresOperator.cnpg.recovery.backupName`
  (or `volumeSnapshotName`) creates the cluster from one of its snapshots
  instead of empty. CloudNativePG reads it only when it creates the cluster,
  so the chart refuses it while the cluster exists:
  [Restore the CloudNativePG cluster from a volume snapshot](../../../Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)
  checks the snapshot in a cluster of its own, then deletes the cluster first.
  The `Backup`s the `ScheduledBackup` takes now belong to nothing
  (`backupOwnerReference: none`, where it was `self`), so they stay when it is
  deleted (`backup.enabled: false`, `helm uninstall`): delete the ones you no
  longer need, with their snapshots. Backups taken before keep the
  `ScheduledBackup` as their owner.

- **18.5.0** — **`migrate.enabled: false` behind PgBouncer
  in transaction mode is refused.** With `migrate.enabled: false` every pod
  applies the migrations when it starts. Pods that start together now take
  turns at the schema migrations, as they already did at the data and startup
  migrations, through Postgres session-level advisory locks, which do not hold
  through transaction pooling. The upgrade stops and says so: set
  `pgbouncer.poolMode: session`, or `migrate.enabled: true` (the default). A
  pod that finds another one applying the schema migrations logs "Waiting for
  another OneUptime process to finish the schema migrations" every 30 seconds,
  for at most 15 minutes. See
  [Connection pooling with PgBouncer](../../../Docs/Postgres.md#connection-pooling-with-pgbouncer-optional).

- **18.5.0** — **With the Enterprise Edition's backups set
  up, an upgrade backs PostgreSQL up before its migrations.** When scheduled
  backups are on and the upgrade has schema migrations to run, the migration
  Job queues a backup, which the pods of the release that runs take, and
  migrates nothing until it has succeeded. A backup that fails, or is not done
  within `migrate.preUpgradeBackup.timeoutMinutes` (60), fails the Job with
  the backup's error. With `migrate.hook: true`, `helm upgrade` waits for the
  backup: allow for it in `--timeout`. The Job's `activeDeadlineSeconds`, when
  set, is lengthened by the backup's timeout. `migrate.preUpgradeBackup.skip:
  true` upgrades once without it. See
  [Upgrading](installation.md#upgrading).

- **18.5.0** — **An upgrade that skips a major version is
  refused**, as `npm run update` refuses it under Docker Compose. `helm
  upgrade` stops before it changes anything when the app Deployment runs 16.x
  and the upgrade brings 18.x, and names the versions to take in turn; under
  Argo CD, where the chart cannot read the cluster, the migration Job refuses
  it before it migrates anything, from the version the database is migrated
  to. That version is recorded from this release on, so the Job checks the
  upgrades after it. Set `migrate.allowMajorSkip: true` for one upgrade to
  skip on purpose. See [Upgrading](installation.md#upgrading).

- **18.4.0** — Without a `scale` profile,
  every pod requests CPU and memory, and each Node.js service gets a
  memory limit ([Resources](configuration.md#resources)). Before, a service
  whose `resources` were empty ran BestEffort: nothing reserved for it on its
  node, first to be evicted when the node ran short of memory, and a Node.js
  heap of up to 8096 MB whatever the node had. **This only changes services
  whose `resources` you left empty**, without a `scale` profile; a `scale`
  profile, or anything you set, wins as before.

  - **Check what each Node.js service uses before you upgrade**, with
    `kubectl top pod`. The new limits are the app 4Gi, each probe 4Gi, nginx
    2Gi, the migration Job 2Gi and the global Runner 1Gi: several times what
    the app, nginx and a probe were measured to use with 100 monitors (659,
    389 and 173 MiB), but a busy install can use more, and a container that
    reaches its limit is restarted. For one that uses more than half of its
    new limit, set its `resources` before you upgrade, with a higher limit,
    as [Resources](configuration.md#resources) shows.
  - **The pods now need room on their nodes.** Together they request about
    2 CPUs and 4 GiB of memory, Valkey's included. A pod no node has room for
    stays `Pending` until you add a node (a cluster autoscaler adds one
    itself) or set lower requests.
  - **PostgreSQL and ClickHouse get requests and no memory limit**, so their
    memory use, and PostgreSQL's tuning, stay as they were.
  - To run a service as before, with no requests and no limits, set its
    `resources` to `requests: {}`.

- **18.4.0** — `scale: small`, which replaces
  `profiles/small.yaml` (see above), no longer runs the telemetry writer
  tier. The upgrade
  removes its Deployment and Service, the app and the worker restart without
  `TELEMETRY_WRITER_URL`, and the worker writes telemetry to ClickHouse
  itself, as a stock install does. That frees the 512 MiB the writer pod
  requested. The tier keeps ClickHouse's inserts at a fixed count however far
  the workers scale, and the profile's one worker does not autoscale, so it
  bounded nothing. **If you autoscale the workers with `scale: small`**, or
  want the tier for another reason, set `telemetryWriter.enabled: true`: it
  runs at the size the profile gave it before. The `medium`, `large` and
  `petabyte` profiles are unchanged.

- **18.4.0** — The worker pods start the queues'
  consumers alone (`worker.role: worker`, `APP_ROLE=worker`), and the
  telemetry writer pods the Telemetry feature set alone
  (`telemetryWriter.role: telemetry-writer`). Before, both started every
  feature set of the App: the API, the UI, the docs, MCP, and OTLP gRPC and
  MQTT listeners, none of which anything reaches on them. Measured on 18.3.0,
  a worker pod was ready in 14 to 17 s instead of 21 to 23 s and used about
  30 MiB less at rest; a telemetry writer pod, 13 to 14 s instead of 17 to
  19 s and about 20 MiB less. Nothing to do on upgrade. To have either start
  everything again, set `worker.role: all` or `telemetryWriter.role: all`
  ([Worker tier](configuration.md#worker-tier)).

- **14.0.0 (2026-09-21)** — The app ships as two editions, and the image
  now decides which one runs. The **Community Edition** images
  (`image.type: community-edition`, the default) are Apache-2.0, include SAML
  and OIDC single sign-on, global SSO and "Require SSO to sign in", and do not
  contain the repository's `ee/` directory. The **Enterprise Edition** images
  (`image.type: enterprise-edition`, the `enterprise-` tags) add the enterprise
  modules from `ee/`: SCIM, team compliance, audit logs and the Admin Dashboard
  Health dashboards, licensed under the
  [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE).
  No migration runs and your configuration is never deleted, whichever edition
  you run. Check which case below is yours before upgrading.

  - **Community Edition with no SCIM configured:** nothing to do. Upgrade as
    usual.
  - **`image.type: enterprise-edition`:** no values change. The chart already
    pulls the `enterprise-` images, which now contain `ee/`. An install with no
    license gets a **14-day trial**, counted from its first start of this
    release. The trial is for evaluation: production use of the Enterprise
    Edition requires a subscription under the OneUptime Enterprise License
    ([sales@oneuptime.com](mailto:sales@oneuptime.com)). **If you use SCIM or
    audit logging, activate a license before the trial ends.** After the
    trial, until a master admin activates a license on Settings > License in
    the Admin Dashboard, SCIM and audit logging stop: your identity
    provider's SCIM requests are refused and audit logging stops recording. At
    the same time enterprise configuration becomes read-only and the Health
    dashboards are locked. Single sign-on is not affected. Everything resumes,
    without a restart, when a license is activated, and core monitoring is
    never affected. A license that expires later gets a 30-day grace period
    before the same happens.
  - **Community Edition with SCIM configured:** set `image.type:
    enterprise-edition` before you upgrade to keep it. If you stay on the
    Community Edition, SCIM provisioning stops, deprovisioning included. Read
    [Switching from Enterprise to Community](https://oneuptime.com/docs/self-hosted/enterprise#switching-from-enterprise-to-community)
    first: it explains what stops and who to remove. Single sign-on is not
    affected: the Community images serve it too.
  - `IS_ENTERPRISE_EDITION` is deprecated and informational only. The chart
    still sets it from `image.type`, but nothing gates on it, and setting it
    to `true` through `extraEnv` on the Community images turns nothing on.
  - See the [Enterprise Edition](https://oneuptime.com/docs/self-hosted/enterprise)
    page for the feature comparison and licensing, and the
    [upgrading guide](https://oneuptime.com/docs/installation/upgrading#community-and-enterprise-edition-images)
    for the same steps with Docker Compose.

  Also in 14.0.0:

  - **Chart probes honor `probes.<key>.allowPrivateNetworkMonitors` again**
    ([#3879](https://github.com/OneUptime/oneuptime/issues/3879)). 12.0.34 (and
    so 13.0.0) added a private-address check to API, Website and External Status
    Page monitors, which had none before, and at the same time made the probes
    this chart deploys ignore the value, because they register themselves as
    global probes. Monitors of internal services started failing on upgrade,
    with no setting that brought them back. **Nothing changes unless you set the
    value**: it still defaults to `false`. Chart probes are global probes, so
    setting it applies to monitors from **every project** on the instance, and
    `helm upgrade` prints a reminder naming the probes it is on. Loopback,
    link-local and the cloud metadata endpoint (`169.254.169.254`) stay blocked
    on every probe, whatever the value. With `billing.enabled: true` the value
    is still ignored on chart probes, which stay public-only; the probe logs a
    warning at startup and `helm upgrade` prints an `IGNORED VALUES` notice
    instead of dropping it silently. Deploy a private probe for internal
    targets there.
  - **OTLP ingest acknowledges a batch only after the queue accepts it.** 13
    answered `200` first and enqueued afterwards, so a batch the queue rejected
    was lost silently. 14 answers `503` with `Telemetry queue unavailable.
    Please retry.`, and the gRPC endpoint returns `UNAVAILABLE`; both are
    retryable, and exporters retry. Nothing to set, but exporter retries and
    queue backpressure are now visible where data used to disappear — worth
    knowing if you size ingest capacity from these values.
  - **Re-save your IPv6 Ping, Port and SSL monitors after upgrading.** A Ping or
    Port destination pasted with surrounding whitespace used to be stored
    truncated (`2001:518:2800:9::2 ` became the host `2001` with port `518`),
    silently. 14 fixes the parsing, and fixes IPv6 Ping monitors failing
    instantly on macOS and FreeBSD probes and IPv6 SSL monitors failing with
    `ENOTFOUND`. There is no migration for destinations already stored, so
    re-open and save each one; monitors that were failing permanently will start
    reporting the truth, which may resolve incidents or raise new ones.
  - **The Admin Dashboard Health dashboards and the Query Console need the
    Enterprise Edition**, with the PostgreSQL and Valkey health alerts. On 13
    they came with `IS_ENTERPRISE_EDITION=true` alone. ClickHouse capacity
    monitoring and pruning, migration status, global probes and the support
    bundle are in both editions.
  - **Schema:** one migration, a nullable column added to the single-row
    `GlobalConfig` table. No ClickHouse migration, nothing dropped, nothing
    long-running.

- **13.0.0 (2026-09-07)** — The cache and queue tier is Valkey, the
  BSD-licensed fork of Redis 7.2, and everything is named for it. **No values
  file needs editing**, but read the last two bullets before upgrading
  production.

  - Values: `redis:` → `valkey:` and `externalRedis:` → `externalValkey:`. The
    old keys still work — whatever you set under them is layered on top of the
    new defaults — and `helm upgrade` prints a deprecation notice listing the
    ones it found. Where you set the same setting under both names, the legacy
    one wins.
  - Objects: `<release>-redis` → `<release>-valkey`, `<release>-redis-master` →
    `<release>-valkey-master`, the generated Secret's key `redis-password` →
    `valkey-password`, and — if you bring your own cache — the Secret
    `<release>-external-redis` → `<release>-external-valkey`. The chart reads
    your existing `<release>-redis` Secret and carries the password across, so
    nothing rotates; the external one is re-rendered from your values (legacy
    `externalRedis:` keys included), so its contents carry across too. Both old
    Secrets are annotated `helm.sh/resource-policy: keep`, so they stay behind
    holding now-unused copies — delete them once the upgrade has stuck. Until
    you do, your own manifests that reference `<release>-external-redis` by name
    keep resolving, but against a copy the chart no longer updates: repoint them
    at `<release>-external-valkey`.
  - Environment: the app now reads `VALKEY_*` and falls back to `REDIS_*`. The
    chart emits both, from the same values and the same secret key, so an app
    image pinned to an older release keeps working.
  - **`extraEnv` overrides need renaming.** If you point at a managed cache with
    `extraEnv: [{name: REDIS_HOST, ...}]` rather than with `externalValkey:`,
    your override is now ignored: the app reads `VALKEY_HOST`, which this chart
    sets to its own cache. Rename those entries to `VALKEY_*` — the chart warns
    on install if it finds chart-wide ones, but it cannot see per-service lists.
  - **The cache and queue restart once.** Renaming the StatefulSet recreates its
    pod, and the bundled cache holds nothing on disk (`appendonly no`, `save ""`,
    no `dir`), so the cache is cold afterwards and BullMQ jobs that were waiting,
    delayed or backing off are gone. Repeatable/cron jobs re-register themselves
    on reconnect. Upgrade at a quiet moment if in-flight telemetry or workflow
    retries matter to you. For the same reason a `persistence.enabled: true`
    volume never held anything: the new StatefulSet takes a fresh
    `data-<release>-valkey-0` and the old `data-<release>-redis-0` can simply be
    deleted to stop paying for it.
  - The Service is also published under its old name, `<release>-redis-master`,
    so pods that have not yet rolled reconnect on their own rather than resolving
    NXDOMAIN for the length of the rollout. Set `valkey.legacyServiceAlias: false`
    to drop it once everything has rolled.
  - See the [upgrading guide](https://oneuptime.com/docs/installation/upgrading)
    for the full 12 -> 13 migration, including how to verify the cache
    afterwards and what a rollback to 12 needs.

- **12.0.21 (2026-08-24)** — The Cal.com booking webhook is removed. Delete any
  `marketing.cal:` block from your values files — the chart schema rejects
  unknown keys, so `helm upgrade` fails validation with
  `marketing: Additional property cal is not allowed` while one remains. The
  key set `CAL_WEBHOOK_SECRET` on the App, which verified inbound Cal.com
  `BOOKING_CREATED` deliveries and emitted them as `meeting_booked` marketing
  events; no booking webhook is received or emitted any more, so any Cal.com
  webhook pointed at `/api/cal-webhook` can be deleted on the Cal.com side too.
  `marketing.webhook.url` / `marketing.webhook.secret` are unaffected — they
  keep delivering the remaining conversion events, minus `meeting_booked`.

- **12.0.0 (2026-08-04)** — The AI Agent and the Runbook Agent merged into the
  OneUptime Runner. Rename any `aiAgent:` block in your values files to
  `runner:` (subkeys are unchanged) — the chart schema rejects unknown keys,
  so `helm upgrade` fails validation while an `aiAgent:` block remains.
  Workloads are renamed from `<release>-ai-agent` to `<release>-runner`, and
  the release secret key `ai-agent-key` becomes `runner-key` (regenerated
  automatically; the in-cluster Runner re-registers itself). The KEDA metric
  name `oneuptime_ai_agent_queue_size` is unchanged. See the
  [upgrading guide](https://oneuptime.com/docs/installation/upgrading) for
  the full v11 → v12 migration, including redeploying Runbook Agents
  installed on your own hosts.

- **9.0.0 (2025-11-21)** — Kubernetes Ingress objects are no longer created.
  OneUptime already ships an ingress gateway container that manages TLS
  certificates, status page domains, and routing. Remove any `oneuptimeIngress`
  overrides from your values files and ensure `nginx.service.type` matches how
  you expose the ingress gateway (for example `LoadBalancer`).

## Chart dependencies

These charts are used as dependencies for some components. You don't need to
install them separately. Read each chart's own README to understand its
configuration options.

| Chart                          | Description                                                                                 | Repository |
|--------------------------------|---------------------------------------------------------------------------------------------|------------|
| `keda`                         | Kubernetes Event-driven Autoscaling — installed only when `keda.install` (or, unset, `keda.enabled`) is `true`. | https://kedacore.github.io/charts |
| `cloudnative-pg`               | CloudNativePG operator — installed only when `postgresOperator.cnpg.enabled` is `true`.     | https://cloudnative-pg.github.io/charts |
| `altinity-clickhouse-operator` | Altinity ClickHouse operator — installed only when `clickhouseOperator.altinity.enabled` is `true`. | https://helm.altinity.com/ |
