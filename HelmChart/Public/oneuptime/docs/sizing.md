# Sizing

One setting picks the size of a OneUptime install: `scale`. This page says
what each profile runs, how to print exactly what your configuration runs,
and how to tell when to move up.

> **Numbers on this page are ceilings, not measured throughput.** A profile
> sets how many pods each service may run and what each pod requests. How much
> telemetry or how many monitors that carries depends on your mix (span sizes,
> log volume, check intervals, synthetic monitors), so watch the signals under
> [When to move up](#when-to-move-up) rather than trusting a single number.

## The profiles

| | `small` | `medium` | `large` | `petabyte` |
| --- | --- | --- | --- | --- |
| For | one team, a few nodes | production: highly available stateless tiers; the databases stay single pods unless `highAvailability` is on | high-volume telemetry | very large fleets |
| Background jobs in their own pods (`worker`) | yes | yes | yes | yes |
| Paging and the probes' results in their own pods (`criticalWorker`) | no | yes | yes | yes |
| ClickHouse writes in their own pods (`telemetryWriter`) | no | yes | yes | yes |
| Telemetry intake in its own pods (`ingest`) | no | no | yes | yes |
| Autoscaling (HPA), most pods per service | off | 20 | 50 | 100 |
| Fewest pods per autoscaled service | 1 | 2 | 3 | 4 |
| PgBouncer in front of Postgres | no | yes | yes | yes |
| Pod Disruption Budgets | no | yes | yes | yes |
| Postgres `max_connections` (built-in) | 500 | 500 | 1000 | 1500 |
| CloudNativePG instances, when on | 1 | 3 | 3 | 3 |
| Altinity ClickHouse shards x replicas, when on | 1 x 1 | 1 x 2 | 2 x 2 | 4 x 2 |
| Dedicated queue Valkey (`valkey.queue`), new installs | no | yes | yes | yes |
| Queue-driven tiers on KEDA, with `keda.enabled: true` | yes | yes | yes | yes |

On `small`, the worker writes to ClickHouse itself. It runs as one pod that
does not autoscale, so it already makes at most 4 inserts at once, and a
telemetry writer would bound nothing and cost a pod. Set
`telemetryWriter.enabled: true` to run one anyway, for example once you
autoscale the workers
([Telemetry writer tier](configuration.md#telemetry-writer-tier)).

From `medium` up, on-call paging, the probes' results, the telemetry
monitors' evaluations and new incidents' follow-ups run on critical worker
pods of their own, so a flood of telemetry, which the workers take, cannot
slow them. On `small` the worker runs them with the rest. Set
`criticalWorker.enabled: true` to split them out there too
([Critical worker tier](configuration.md#critical-worker-tier)).

Each profile also sets every pod's CPU and memory, the built-in databases'
volume sizes, ClickHouse's mark caches and Valkey's I/O threads. Any setting
you give yourself wins over the profile's. Every number each profile sets is
in [_scale-profiles.tpl](../charts/oneuptime-partials/templates/_scale-profiles.tpl),
the one place the chart defines them.

No profile makes the databases highly available by itself: PostgreSQL,
ClickHouse and Valkey stay single pods, and a node drain stops OneUptime until
each pod starts again elsewhere. Their rows above apply once an operator runs
them.

Two parts each take one more setting, because they come from bundled
operators that the chart installs only when told to:

- **KEDA** (`keda.enabled: true`): the queue-driven tiers the profile runs
  (worker, critical worker, telemetry writer, ingest) then scale on queue
  backlog and shed rate rather than CPU. It installs in the same
  `helm install`
  ([KEDA](../../../Docs/Keda.md)).
- **Highly available databases** (`highAvailability: true`): on a new
  install, PostgreSQL on CloudNativePG (a primary and two standbys, with
  automatic failover) and ClickHouse on the Altinity operator (two replicas
  per shard and a three-node ClickHouse Keeper), each with a
  PodDisruptionBudget, and the queue Valkey, in the same `helm install`
  ([Databases](databases.md#high-availability)). The profile sizes them, and
  for `large` and `petabyte` plans ClickHouse's shards up front: a shard added
  later starts empty and takes only new rows, so a new install that expects to
  grow should start on the profile it grows into. Each operator can also be
  turned on alone (`postgresOperator.cnpg.enabled: true`,
  `clickhouseOperator.altinity.enabled: true`).

The cache Valkey stays a single pod with every setting. For a cache that fails
over, point OneUptime at a replicated Valkey of your own with Sentinel
(`valkey.enabled: false` and `externalValkey.sentinel`).

For a new install that will grow, start on the operator layout: it grows by
adding instances, replicas and shards, never by moving data to a new
database. `highAvailability` moves no data: on an existing install, the
databases stay where they are, and the install notes say how to move each one,
in two upgrades with `migrateFrom: standalone`
([Postgres](../../../Docs/MigratePostgresStandaloneToOperator.md),
[ClickHouse](../../../Docs/MigrateClickhouseStandaloneToOperator.md)). The
chart refuses an operator value that would switch without it, rather than
start OneUptime on an empty database.

```bash
helm install oneuptime oneuptime/oneuptime -f values.yaml \
  --set scale=large \
  --set keda.enabled=true \
  --set highAvailability=true
```

`helm install` and `helm upgrade` look at the cluster to tell a new install
from an existing one, and so does Flux, which installs through Helm.
`helm template` (Argo CD, a pipe into kubectl) cannot, so there the chart asks
for `postgresOperator.cnpg.enabled` and
`clickhouseOperator.altinity.enabled` beside `highAvailability`: `true` for a
new install, `false` for an install whose data is in the built-in databases.

Cold storage for ClickHouse (S3, GCS or Azure) needs a bucket of yours, so no
profile turns it on: see
[S3 / GCS / Azure Cold Tiering](databases.md#s3--gcs--azure-cold-tiering).

Without a profile, each service runs one pod with little CPU and memory, and
nothing autoscales. `helm install` and `helm upgrade` then end with a note
that says so, with how much telemetry a day ClickHouse's volume has room for
and the command that chooses a profile.

## Starting tiers

Find the telemetry you send a day and how long you keep it, then set the
row's `scale` profile and volumes in your values. A volume marked "the
profile's" is the one the profile gives a new install; set the others
yourself, as `clickhouse.persistence.size` and
`postgresql.primary.persistence.size`. The product docs'
[Sizing & Capacity Planning](https://oneuptime.com/docs/installation/sizing)
page has the same table, with what makes each database grow.

| Telemetry a day, before compression | Kept for | `scale` | ClickHouse volume | PostgreSQL volume | Pods request, at least | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Up to 7 GB | 15 days | `small` | 50Gi, the profile's | 25Gi, the profile's | 2.0 CPUs, 4.1 GiB | `docker-compose.yml` |
| Up to 7 GB | 30 days | `small` | 100Gi | 25Gi, the profile's | 2.0 CPUs, 4.1 GiB | `docker-compose.yml` |
| Up to 30 GB | 15 days | `medium` | 200Gi, the profile's | 100Gi, the profile's | 10.4 CPUs, 21.3 GiB | `docker-compose.yml` and `docker-compose.scale.yml` |
| Up to 30 GB | 30 days | `medium` | 400Gi | 100Gi, the profile's | 10.4 CPUs, 21.3 GiB | `docker-compose.yml` and `docker-compose.scale.yml` |
| Up to 30 GB | 90 days | `medium` | 1200Gi | 100Gi, the profile's | 10.4 CPUs, 21.3 GiB | `docker-compose.yml` and `docker-compose.scale.yml` |
| Up to 100 GB | 30 days | `large` | 1Ti on each of 2 shards, the profile's | 500Gi, the profile's | 45.5 CPUs, 148.0 GiB | None |
| Up to 100 GB | 90 days | `large` | 2Ti on each of 2 shards | 500Gi, the profile's | 45.5 CPUs, 148.0 GiB | None |
| Up to 400 GB | 90 days | `petabyte` | 4Ti on each of 4 shards, the profile's | 2Ti, the profile's | 121.4 CPUs, 381.0 GiB | None |

ClickHouse's volume is the telemetry a day ÷ 3 (logs compress about 5:1 and
metrics about 2:1) × (the days kept + 1, for the day on disk before each
midnight's deletion) × 1.3, for merges and growth
([_scale-profiles.tpl](../charts/oneuptime-partials/templates/_scale-profiles.tpl),
`oneuptime.scale.telemetryStorage`). That is a formula, not a measured
install: watch the disk (Admin Dashboard > Health > Capacity) and adjust.
The `large` and `petabyte` rows need `highAvailability: true` on a new
install: it runs ClickHouse on the Altinity operator, with the profile's
shards and two replicas of each. Their volumes are each replica's, set as
`clickhouseOperator.altinity.persistence.size`, and PostgreSQL's as
`postgresOperator.cnpg.persistence.size`.

The requests are what OneUptime's pods and the built-in databases request at
their fewest pods, before autoscaling adds any. With `highAvailability`, the
operators run the databases in more pods, each requesting its own: three
PostgreSQL instances, two replicas of each ClickHouse shard, and three
ClickHouse Keeper nodes. Docker Compose runs everything on one server, so it
goes up to `medium`, with the files the row names.

These are a new install's requests, with the queue Valkey (`valkey.queue`)
from `medium` up. `helm upgrade` to a profile adds none to an install that
runs without one, unless `valkey.queue.enabled` says so, and such an install
requests 10.2 CPUs, 20.3 GiB on `medium`, 44.5 CPUs, 132.0 GiB on `large` and
119.4 CPUs, 349.0 GiB on `petabyte`.

A profile sizes new volumes only. For an install that has its volumes, set
the bigger size and run `helm upgrade`: the chart grows each volume in place,
where its storage class allows.

## Let the chart choose: `scale: auto`

With `scale: auto`, the chart chooses `small` or `medium` from your cluster's
nodes as it installs. It adds up the CPU and memory that the nodes OneUptime
can run on have to allocate: nodes that are Ready and not cordoned, that run
Linux, which every image the chart runs is built for, that the chart-wide
`nodeSelector` and the required terms of `affinity.nodeAffinity` choose, and
whose `NoSchedule` and `NoExecute` taints the chart-wide `tolerations`
tolerate. So the Windows nodes of a mixed cluster play no part, and a node
pool you set aside for OneUptime, with a taint such as
`dedicated=oneuptime:NoSchedule` and a label, is the pool it sizes from, once
the values tolerate the taint and select the label. A
service's own `nodeSelector` or `affinity` plays no part: to size from the
nodes one service is kept on, name the profile instead. From 15 CPUs and
28 GiB, about what nodes of 16 vCPUs and 32 GiB between them have, it chooses
`medium`; below that, `small`. The install notes say what it chose, and from
what, naming the values that narrowed the nodes.

It chooses once. The ConfigMap `<release>-scale-auto` keeps the choice, and
every `helm upgrade` runs that profile however the cluster changes, so nodes
coming and going never resize a running install. To have the next upgrade
choose again, delete the ConfigMap; to choose yourself, set `scale` to a
profile.

`helm template` (Argo CD) cannot see the nodes, so there `auto` runs `small`:
name the profile instead. Listing the nodes also takes a read of the whole
cluster: where you may act in one namespace alone, Kubernetes refuses it and
`helm install` fails with `nodes is forbidden`. Name the profile there too.

## What your configuration runs

The chart prints a sizing report from the same numbers its templates use.
It lists, for each service, its pods at the least and at full scale-out and
what each pod requests, then the totals your cluster must have room for, and
the databases' pods and volumes. It needs no cluster:

```bash
helm template oneuptime oneuptime/oneuptime -f values.yaml \
  --set scale=large --set sizing.report=true \
  -s templates/sizing-report.yaml
```

```text
#  Service          Pods        CPU request  Memory request  Memory limit
#  nginx            3-50        500m         512Mi           2Gi
#  app              3-50        2            6Gi             8Gi
#  worker           1-100       2            6Gi             8Gi
#  criticalWorker   2-20        1            2Gi             4Gi
#  ingest           2-50        2            3Gi             4Gi
#  telemetryWriter  2-10        2            6Gi             8Gi
#
#  These services request, at their least: 13 pods, 19.5 CPU, 47.5 GiB of memory.
#  At full scale-out:                       280 pods, 465.0 CPU, 1175.0 GiB of memory.
#
#  Postgres: CloudNativePG, 3 instance(s), a 500Gi volume each.
#  ClickHouse: Altinity operator, 2 shard(s) x 2 replica(s) = 4 pods, a 1Ti volume each.
#  Valkey (cache): built in, 1 pod, in memory only.
#  Valkey (queues): built in, 1 pod, persisted to a volume (valkey.queue).
```

That is `large` with KEDA and both operators on. With `sizing.report: true`
in your values, `helm install` and `helm upgrade` print the same report after
they finish.

Full scale-out is what the cluster needs when every autoscaled service runs
its most pods at once, as under a burst of traffic. A cluster autoscaler
needs room to grow to it; a fixed cluster needs it from the start, or lower
`maxReplicas` (`autoscaling.maxReplicas`, or a service's own
`<service>.autoscaling.maxReplicas` or `<service>.keda.maxReplicas`).

The install notes also check two budgets at full scale-out and say which
setting to change when one is over: the Postgres connections all pods can
open, against what Postgres (or PgBouncer) accepts, and the ClickHouse
inserts running at once, against 60% of ClickHouse's `max_concurrent_queries`.

## When to move up

Move to the next profile, or raise a service's `maxReplicas`, when these hold
at your busy hour. Admin Dashboard > Health > Capacity shows them side by
side, and OneUptime emails its master admins when one crosses its threshold:

- **Queues fall behind.** The oldest waiting job in a queue keeps getting
  older (Health > Queues). Workers at their most pods with a growing backlog
  need a bigger profile, or KEDA to add pods sooner.
- **Telemetry is refused.** The ingest endpoints answer 429 while Valkey is
  near its memory cap, or ClickHouse holds inserts (Health > Telemetry,
  Health > ClickHouse).
- **Postgres connections run short.** Connections in use stay near
  `max_connections` (Health > Postgres). Behind PgBouncer (`medium` and up),
  statements wait in its pool for one instead: raise `pgbouncer.defaultPoolSize`
  with `max_connections` (Health > Capacity).
- **Valkey's memory runs high.** It refuses new writes at its cap, by design,
  rather than evict queued work (Health > Redis).
- **ClickHouse's disk fills.** A disk 80% used or more is near its limit,
  and so is one forecast to fill within 14 days at the telemetry it takes a
  day and keeps (Health > Capacity shows each limit's last 30 days and when
  it runs out). ClickHouse stops saving telemetry once a disk is full. Raise
  `clickhouse.persistence.size` (a bigger profile does not grow an existing
  volume) or keep less telemetry (Health > ClickHouse).
- **Pods sit at their limits.** A service at its most pods with its CPU near
  its target, or pods restarted for running out of memory.

Health > Capacity also says which profile fits, under Plan. It holds the
telemetry of the last 30 days and what ClickHouse's disk settles at to the
[starting tiers](#starting-tiers), with the limits above, and prints the
`helm upgrade` that moves to that profile: your release, namespace and chart
version, `--reset-then-reuse-values`, `--set scale=<profile>`, and, when
ClickHouse's volume has no room for half again as much as its data settles
at, `--set clickhouse.persistence.size=<size>`
(`clickhouseOperator.altinity.persistence.size` on the Altinity operator).
The chart tells the app which profile runs and the size of ClickHouse's
volume ([_capacity-plan.tpl](../charts/oneuptime-partials/templates/_capacity-plan.tpl)).

Moving up changes no data: pods, autoscaling and pool sizes follow the new
profile on the next `helm upgrade`. Two things deliberately do not:

- **Built-in database volumes keep their size.** A bigger disk costs more and
  cannot shrink again. The install notes name the setting that grows one in
  place.
- **ClickHouse shards are not added to an existing installation.** Set
  `clickhouseOperator.altinity.cluster.shardsCount` yourself, after reading
  [Increasing ClickHouse shards](../../../Docs/IncreaseClickhouseShards.md).
