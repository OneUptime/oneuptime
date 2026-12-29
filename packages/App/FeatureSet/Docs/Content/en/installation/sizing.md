# Sizing & Capacity Planning

Plan the CPU, memory and disk for a self-hosted OneUptime on Kubernetes with the [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime). Size the three datastores — **ClickHouse**, **PostgreSQL** and **Valkey** — and the application separately, start from one of the tiers below, and adjust once you have real numbers.

> [!IMPORTANT]
> The chart's defaults are not production sizing. Without a `scale` profile, the services it runs request **little CPU and memory**, about 2 CPUs and 4 GiB in all, and PostgreSQL and ClickHouse get no memory limit and small **25 Gi** volumes, so that the chart installs on any cluster. For anything beyond a trial, set the `scale` profile and the volumes the [starting tiers](#starting-tiers) give for your telemetry.

Running the single-server Docker Compose install instead? Its sizing is simpler: see the [requirements](/docs/installation/docker-compose#requirements) (16 GB of memory, 8 cores and 400 GB of disk recommended).

:::cards
- [What drives each datastore](#what-drives-each-datastore): Three stores that grow with three different things.
- [Starting tiers](#starting-tiers): The `scale` profile and volumes for your telemetry.
- [High availability](#high-availability): Replicas and failover for each datastore.
- [Retention](#retention-and-how-it-affects-storage): The setting that multiplies your disk.
:::

## Size your installation

:::steps
1. Find out how much telemetry you send: the GB of logs, metrics and traces a day. Measure it on a small installation if you can.
2. Decide how many days to keep it. Retention multiplies ClickHouse's disk (see [Retention](#retention-and-how-it-affects-storage)).
3. Work out ClickHouse's disk with the [storage formula](#storage-formula), then PostgreSQL's and Valkey's from their own sections.
4. Find your telemetry and retention in the [starting tiers](#starting-tiers), and set the `scale` profile and the volumes it gives in your Helm values.
5. Turn on [high availability](#high-availability) for the datastores that need it, then watch real usage and adjust.
:::

## What drives each datastore

OneUptime needs three datastores in production. Each grows with something different, so size them independently.

```mermaid title="What each datastore grows with"
flowchart TB
    Tel["Logs, metrics,<br/>traces"] -->|"ingest rate<br/>× retention"| CH[("ClickHouse")]
    State["Monitors,<br/>incidents, users,<br/>job queues"] -->|"entity count,<br/>history<br/>and jobs"| PG[("PostgreSQL")]
    Work["Cache,<br/>counts,<br/>locks"] -->|"activity"| VK[("Valkey")]
```

| Datastore      | What it stores                                                                                                     | What drives its size                                                                       |
| -------------- | ------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------ |
| **ClickHouse** | All telemetry — logs, metrics, traces, exceptions, profiles                                                        | Telemetry **ingest rate × retention**. This is ~95% of your storage and the dominant cost. |
| **PostgreSQL** | Configuration and state — monitors, incidents, alerts, users, teams, projects, workflows, status pages, dashboards. The queues of the background jobs | **Entity count and history**, not telemetry volume. Grows slowly. Its writes grow with the jobs. |
| **Valkey**     | Cache, counts, locks and live updates                                                                              | **Activity**: requests, sign-ins and open pages at once. Memory-bound and modest. Not a source of truth.       |

OneUptime never needs object storage (S3, MinIO) to run. With the Helm chart, ClickHouse can keep older telemetry in an S3, GCS or Azure bucket of yours, as its cold tier: see [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Object-store backups need a bucket too: the Barman Cloud plugin for CloudNativePG, or [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) for ClickHouse. The chart's own CloudNativePG backup (`postgresOperator.cnpg.backup`) takes volume snapshots and needs no object store. CloudNativePG never deletes old snapshots: prune them yourself, or they keep growing.

## ClickHouse — the dominant driver

Almost all of your storage and a large share of your memory go to ClickHouse, because every log line, metric point, trace span and exception lives there.

### Storage formula

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

The day more is on disk before each midnight's deletion (see [Retention](#retention-and-how-it-affects-storage)). Compression depends on the signal; the [starting tiers](#starting-tiers) take 3, a mix of logs and metrics:

| Signal  | Typical compression | What changes it                                                                                             |
| ------- | ------------------- | ----------------------------------------------------------------------------------------------------------- |
| Logs    | About 5:1           | Logs compress well.                                                                                         |
| Metrics | About 2:1           | High label **cardinality** inflates both disk and memory faster than raw volume does. Keep labels low-cardinality. |
| Traces  | Between the two     | The span attributes you send.                                                                               |

### Worked example

A fleet of **10 clusters**, each with about 10 nodes and 100 pods logging at INFO level, produces roughly **50–150 GB of raw logs per cluster over 30 days** (about 1.7–5 GB a day per cluster). Across the fleet, with metrics and traces added and after compression, budget roughly **5–15 GB a day of compressed telemetry**.

| Retention | Single replica | 2 replicas + 30% headroom |
| --------- | -------------- | ------------------------- |
| 30 days   | ~150–450 GB    | **~0.4–1.2 TB**           |
| 90 days   | ~0.45–1.35 TB  | **~1.2–3.5 TB**           |

Storage scales **linearly with retention**: a 90-day window costs about three times a 30-day one.

Once the server runs, **Admin Dashboard → OneUptime Health → Capacity** shows how full ClickHouse's disk is, its last 30 days and when it fills, and the master admins get an email at 80%, or once it is forecast to fill within 14 days, and again at 90%. See [ClickHouse Disk](/docs/self-hosted/clickhouse-disk).

### Memory and disk type

- **Use NVMe or SSD.** Telemetry is write-heavy with bursts of aggregation reads; ClickHouse on spinning disks struggles.
- **Give ClickHouse generous memory.** Aggregation queries are memory-intensive. As a rule of thumb, size memory to 25–50% of your _hot_ (recently queried) compressed data, with a practical floor of 16 GB for any real production fleet.
- **Police metric cardinality.** It is the biggest single lever on both ClickHouse memory and disk. Enforce low-cardinality label conventions where you collect metrics, and watch the number of active series.

## PostgreSQL — configuration and state

PostgreSQL stores your configuration and operational state, not telemetry, so it grows slowly and stays small next to ClickHouse. Even large deployments are typically in the tens of GB. The default **25 Gi** volume is fine for small installs; plan 50–100 GB for larger ones, with headroom for incident and alert history.

It also holds the queues of OneUptime's background jobs: the probes' results, on-call paging, notifications, workflows and the scheduled jobs. Each job is a row that is written as it is queued, changed when a worker takes it and when it ends, and deleted later. PostgreSQL's writes therefore grow with how many checks your monitors run: put it on an SSD. Each server that works the queues also keeps one connection open, on which it hears of new jobs. While the workers keep up, the queues take little space, as each keeps only its latest finished jobs. When they fall behind, or no server works a queue, its jobs pile up on PostgreSQL's disk until they run: see [When no server works the queues](/docs/self-hosted/architecture#when-no-server-works-the-queues).

Resolved incidents and alerts stay until each project picks how long to keep them. To hold every project to a limit, set **Keep for at most** under **Admin Dashboard → Settings → Server → Data Retention**: see [A limit for the whole server](/docs/incidents/settings#a-limit-for-the-whole-server).

With many app, worker and probe replicas, database connections can run out before storage does. Each pod opens up to 50 connections by default, and the bundled PostgreSQL allows 500. The chart includes an optional **PgBouncer** connection pooler (`pgbouncer.enabled`) for exactly this: turn it on for deployments with many replicas.

## Valkey — cache, counts and locks

The cache tier runs [Valkey](https://valkey.io), the BSD-licensed fork of Redis 7.2, as a cache, and for counts such as those of the rate limits, locks and live updates. Any Redis-protocol server can stand in for it, and the sizing below applies either way. It is **memory-bound**, and persistence is **off by default**: it is not a source of truth and can be rebuilt. Background jobs wait in PostgreSQL, so a backlog of them does not fill it; 2–8 GB of memory covers most deployments. The chart gives it a 4 Gi memory limit and caps its data at 75% of that, 3 GiB (`valkey.maxmemory`), where it refuses writes. Its eviction policy is `noeviction`, so watch its memory: once it is full, nobody can sign in.

## Application compute

Beyond the datastores, size the stateless workloads. Until you set their `resources`, each runs with **small requests and a memory limit**: 4 Gi for the app, each probe and its `browser-runner`, 3 Gi for the workers and the telemetry writer, and 2 Gi for the ingress gateway, with no CPU limit. Anything you set in a workload's `resources` replaces all of these, so set its requests and its limit together. Each runs with one replica, except the telemetry writer, which runs two.

| Workload | Values key | Grows with |
| --- | --- | --- |
| App: dashboard, API and ingest | `app` | Users, API calls and incoming telemetry |
| Workers, when split from the app | `worker` | Telemetry and background job processing |
| Probes | `probes` | The number of active monitors |
| Ingress gateway | `nginx` | Request volume |
| Telemetry writer, when turned on | `telemetryWriter` | Not with load: it batches every telemetry insert into ClickHouse, so it is sized to what ClickHouse can take |

The memory limit of its container (`resources.limits.memory`) is the most each may use: Kubernetes ends and restarts one that needs more. Raise the limit to give it more memory. None of them runs Node.js any more, so there is no heap to size, and `NODE_OPTIONS` changes nothing.

The chart bundles **KEDA**, so the app, workers, probes and the global Runner can scale on their queue backlog. Turn on `keda.enabled` together with each service's own `keda.enabled` (`app.keda.enabled`, for example). With a `scale` profile, `keda.enabled` alone is enough for the workers, the critical workers, the telemetry writer and the ingest tier the profile runs: their own `keda.enabled` ships unset, and `false` keeps one off KEDA. On a cluster that has no KEDA yet, the same install brings it: see the chart's [KEDA guide](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md). Services that KEDA does not manage can use a CPU or memory autoscaler instead (`autoscaling`).

You don't have to set up sticky sessions for the app's replicas. A page opens its live updates as one WebSocket: a single request, after which the connection stays with the app pod that answered it. On a network that blocks WebSockets, the browser falls back to HTTP long-polling, whose requests all have to reach the same app pod, and the ingress gateway keeps them on one: its answer to the first sets the `oneuptime_realtime_route` cookie, which names the app pod that answered, and the page's later requests go to that pod for as long as it runs. It does so through its connection pools to the app: with `nginx.upstreamKeepalive.enabled: false`, it sends each request to any app pod, and long-polling works with one app replica only. If your own ingress controller sends requests to the app in the gateway's place (`nginx.enabled: false`), give `/realtime` cookie affinity there.

## Running many monitors

Every worker of every probe asks the app pods for the monitors that are due, a batch at a time, and each due monitor goes to exactly one of them. All the one-minute monitors come due together at the start of each minute, so what matters is how quickly a whole minute's worth is handed out. Those checked less often each have their own minute of their interval, so a minute brings only a share of them: see [When probes check](/docs/monitor/criteria-and-statuses#when-probes-check). The numbers below were measured before that, with 39,700 monitors (28,200 checked every minute and 11,500 every five minutes, all in the same one) on one probe of 20 replicas, every database statement made 50 or 100 ms slower than on an idle machine, as on a busy one.

### Hand monitors out in bigger batches

Raise each probe's fetch limit (`monitorFetchLimit` in the Helm chart, `PROBE_MONITOR_FETCH_LIMIT` elsewhere) from 10 to 50. Each request then hands out five times as many monitors at about the same cost. With three app pods and statements 50 ms slower, each minute's 28,200 monitors were handed out within 19 seconds, against 44 with a limit of 10, and the 39,700 due every five minutes within 19 seconds, against 57. A probe replica then runs up to workers × fetch limit checks at once, 150 with 3 workers: give it the memory for them, or add replicas.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### Leave the scheduling limit at its default

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) is how many probe requests each app pod runs at once: a fifth of its database pool, 10 of 50. Each pod has its own, so the app pods you add bring theirs. With all 39,700 due at once and statements 100 ms slower, one probe was handed 313 monitors a second by one app pod, 659 by three and 763 by six, and raising the limit to 20 added 7%. A probe alone may use every slot of a pod, and probes that compete share them fairly. Test Monitor runs have 2 slots of their own, so a test reaches a probe within its ten-second tick however busy the monitors are. Raise the limit only if probe requests keep waiting for a slot while the database has room to spare, and raise the pod's database pool with it.

### One probe or many

Put each monitor on the probes it needs to check from. Each due monitor goes to one replica of its probe, however many replicas ask at once, so one probe with many replicas keeps up as well as many probes do. When monitors are late and no request waits for a slot, the probes are short: add replicas, or let KEDA scale each probe on the monitors it has due.

### Autoscale on what probes wait for

`/metrics/probe-scheduling`, on the app's port, adds up every app pod's view of the last minute. Scale the app pods on its `queueDepth` with KEDA, beside CPU and memory, and alert when monitors are handed out late:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| Field | What it says |
| --- | --- |
| `queueDepth` | Probe requests waiting for a slot now, on every app pod. Above 0 for minutes: add app pods. |
| `slotWaitP95Ms` | How long requests waited for a slot, on the busiest app pod. |
| `refusalsPerMinute` | Probe requests answered busy. |
| `reconnectsAskedPerMinute` | Answers that asked a probe's connection to reconnect, so its next request can go to another app pod: a few a second while an app pod is backed up. Above 0 for minutes: add app pods. |
| `dispatchLagP95Seconds` | How late monitors were handed out, past the moment their interval made them due. Close to your shortest interval while no request waits: add probe replicas. |
| `monitorsLateByAnIntervalPerMinute` | Monitors handed out a whole interval late: checks that were skipped. |
| `monitorTestWaitP95Seconds` | How long Test Monitor runs waited for a probe. |

## Starting tiers

Find the telemetry you send a day and how long you keep it, then set the row's `scale` profile and volumes in your Helm values. A volume marked "the profile's" is the one the profile gives a new install; set the others yourself, as `clickhouse.persistence.size` and `postgresql.primary.persistence.size`. The Helm chart's [sizing page](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) has the same table, with everything each profile runs.

| Telemetry a day, before compression | Kept for | `scale` | ClickHouse volume | PostgreSQL volume | Pods request, at least | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Up to 7 GB | 15 days | `small` | 50Gi, the profile's | 25Gi, the profile's | 2.0 CPUs, 4.1 GiB | `docker-compose.yml` |
| Up to 7 GB | 30 days | `small` | 100Gi | 25Gi, the profile's | 2.0 CPUs, 4.1 GiB | `docker-compose.yml` |
| Up to 30 GB | 15 days | `medium` | 200Gi, the profile's | 100Gi, the profile's | 9.9 CPUs, 19.8 GiB | `docker-compose.yml` and `docker-compose.scale.yml` |
| Up to 30 GB | 30 days | `medium` | 400Gi | 100Gi, the profile's | 9.9 CPUs, 19.8 GiB | `docker-compose.yml` and `docker-compose.scale.yml` |
| Up to 30 GB | 90 days | `medium` | 1200Gi | 100Gi, the profile's | 9.9 CPUs, 19.8 GiB | `docker-compose.yml` and `docker-compose.scale.yml` |
| Up to 100 GB | 30 days | `large` | 1Ti on each of 2 shards, the profile's | 500Gi, the profile's | 44.3 CPUs, 131.3 GiB | None |
| Up to 100 GB | 90 days | `large` | 2Ti on each of 2 shards | 500Gi, the profile's | 44.3 CPUs, 131.3 GiB | None |
| Up to 400 GB | 90 days | `petabyte` | 4Ti on each of 4 shards, the profile's | 2Ti, the profile's | 119.0 CPUs, 348.0 GiB | None |

ClickHouse's volumes come from the [storage formula](#storage-formula), not from a measured install: watch your own disk and adjust, as [Measure before you commit](#measure-before-you-commit) says. The `large` and `petabyte` rows need `highAvailability: true` on a new install: it runs ClickHouse on the Altinity operator, with the profile's shards and two replicas of each. Their volumes are each replica's, set as `clickhouseOperator.altinity.persistence.size`, and PostgreSQL's as `postgresOperator.cnpg.persistence.size`.

The requests are what OneUptime's pods and the built-in databases request at their fewest pods, before autoscaling adds any. With `highAvailability`, the operators run the databases in more pods, each requesting its own: three PostgreSQL instances, two replicas of each ClickHouse shard, and three ClickHouse Keeper nodes. Docker Compose runs everything on one server, so it goes up to `medium`, with the files the row names (see [Docker Compose](/docs/installation/docker-compose)).

A profile sizes new volumes only. For an install that has its volumes, set the bigger size and run `helm upgrade`: the chart grows each volume in place, where its storage class allows.

Every pod that takes telemetry also writes it to a log on its node's own disk until ClickHouse has stored it. Where the nodes have small or slow disks, give that log a volume: set the chart's `telemetryWal.volume` to `claim`, with a faster `telemetryWal.storageClass`, or to `memory`. The chart's [configuration page](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log) compares them.

These tiers size the OneUptime backend. The agent you install on each monitored cluster is covered on the [Kubernetes Agent](/docs/telemetry/kubernetes-agent) page, which also shows how to cut the volume of data it sends.

## High availability

The chart's built-in datastores run as **single instances** by default, under every `scale` profile. On a new install, `highAvailability: true` makes PostgreSQL and ClickHouse highly available in one setting:

| Datastore | For high availability |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` runs it on the bundled [CloudNativePG](https://cloudnative-pg.io) operator (`postgresOperator.cnpg.enabled`) with **3 instances** (`postgresOperator.cnpg.instances`): a primary and two hot standbys, with automatic failover. |
| **ClickHouse** | `highAvailability: true` runs it on the bundled [Altinity](https://github.com/Altinity/clickhouse-operator) operator (`clickhouseOperator.altinity.enabled`) with **2 or more replicas per shard** (`clickhouseOperator.altinity.cluster.replicasCount`). Its bundled ClickHouse Keeper runs **3 nodes** for quorum. Add shards (`shardsCount`) once one node's disk or memory is the limit. |
| **Valkey** | The chart does not replicate Valkey: the cache stays a **single pod**. For a cache that fails over, point OneUptime at a Redis or Valkey of your own with Sentinel (`externalValkey.sentinel`), or at a managed service's primary endpoint (`externalValkey`), not a cluster-mode one. |

> [!WARNING]
> `highAvailability: true` moves no data. On an existing install, the single-instance databases stay where they are, and the install notes print the upgrade that moves each one onto its operator, as the chart's guides describe — for [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) and for [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). Turning on either operator yourself would start a new, empty database, so the chart refuses it until the data moves.

## Retention and how it affects storage

Telemetry retention is a **ClickHouse TTL counted in days**. Every edition has the project's default, under **Project Settings > Telemetry & APM > Data Retention** (**Default Retention (Days)**); when nothing is set, it is 15 days. The [Enterprise Edition](/docs/self-hosted/enterprise) adds overrides: by signal (logs, traces, metrics, profiles), by log severity and trace status, and per service or resource.

Logs, metrics, traces, exceptions and profiles are deleted a day at a time, at the first midnight (ClickHouse server time) after their retention ends, which saves ClickHouse rewriting each day of them every few hours while it expires. Each retention goes on its own: errors kept for 90 days do not keep the rest of their day's traces on disk. Just before midnight, up to one day more than the retention window is still on disk: size logs, metrics, traces, exceptions and profiles for **retention days + 1**.

Because retention multiplies ClickHouse storage, decide it before you size disk. To keep older telemetry on cheaper storage, the Helm chart can move it to an S3, GCS or Azure bucket of yours as ClickHouse fills its volume: see [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). For multi-year compliance retention, extend the retention window and size ClickHouse storage, or its bucket, to match, or export to an external archive of your choosing.

## Measure before you commit

Telemetry volume varies enormously with application log verbosity, namespace count, scrape interval, and whether DEBUG logging is on anywhere. Treat the tiers above as starting points: **collect from your environment for at least four weeks**, measure the actual GB per day for each signal, then size retention and storage from real data.

Once OneUptime runs, **Admin Dashboard → OneUptime Health → Capacity** measures this for you, under **Capacity plan**. It adds up the telemetry each of the last 30 days took, works out what ClickHouse's disk settles at, and reads the capacity checks. The tiers above are where to start, not the most a profile takes. The plan goes by them only where no profile was chosen; it names a bigger one once something on the server is short: a limit is nearly reached, or telemetry is refused because it comes in faster than ClickHouse stores it. It says what it measured and over which days, and prints the change: on Kubernetes, a `helm upgrade` that sets `scale` and, when ClickHouse's volume has no room for half again as much as its data settles at, the volume's size; on Docker Compose, the `config.env` lines to add before `npm start`.

## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Requirements for a single-server install.
- [Self-Hosted Architecture](/docs/self-hosted/architecture): How the components fit together.
- [Kubernetes Agent](/docs/telemetry/kubernetes-agent): The collector that sends cluster telemetry.
- [Enterprise Edition](/docs/self-hosted/enterprise): Retention overrides and the other Enterprise features.
:::
