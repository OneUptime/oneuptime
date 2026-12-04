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
| For | one team, a few nodes | production with high availability | high-volume telemetry | very large fleets |
| Background jobs in their own pods (`worker`) | yes | yes | yes | yes |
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

Each profile also sets every pod's CPU and memory, the built-in databases'
volume sizes, ClickHouse's mark caches and Valkey's I/O threads. Any setting
you give yourself wins over the profile's.

Three parts each take one more setting, because they come from a bundled
operator that the chart can only install when told to:

- **KEDA** (`keda.enabled: true`): the queue-driven tiers the profile runs
  (worker, telemetry writer, ingest) then scale on queue backlog and shed
  rate rather than CPU. It installs in the same `helm install`
  ([KEDA](../../../Docs/Keda.md)).
- **CloudNativePG** (`postgresOperator.cnpg.enabled: true`): Postgres with
  standbys and automatic failover, sized by the profile. Also one install
  ([Postgres](../../../Docs/Postgres.md#first-install-with-the-operator-enabled-one-pass)).
- **Altinity ClickHouse** (`clickhouseOperator.altinity.enabled: true`):
  ClickHouse with replicas, and for `large` and `petabyte` its shards planned
  up front. A shard added later starts empty and takes only new rows, so a new
  install that expects to grow should start on the profile it grows into.

For a new install that will grow, start on the operator layout: it grows by
adding instances, replicas and shards, never by moving data to a new
database. An existing install moves to it with the runbooks
([Postgres](../../../Docs/MigratePostgresStandaloneToOperator.md),
[ClickHouse](../../../Docs/MigrateClickhouseStandaloneToOperator.md)); the
chart refuses the switch until then, rather than start OneUptime on an empty
database.

```bash
helm install oneuptime oneuptime/oneuptime -f values.yaml \
  --set scale=large \
  --set keda.enabled=true \
  --set postgresql.enabled=false --set postgresOperator.cnpg.enabled=true \
  --set clickhouse.enabled=false --set clickhouseOperator.altinity.enabled=true
```

Cold storage for ClickHouse (S3, GCS or Azure) needs a bucket of yours, so no
profile turns it on: see
[S3 / GCS / Azure Cold Tiering](databases.md#s3--gcs--azure-cold-tiering).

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
#  ingest           2-50        2            3Gi             4Gi
#  telemetryWriter  2-10        2            6Gi             8Gi
#
#  These services request, at their least: 11 pods, 17.5 CPU, 43.5 GiB of memory.
#  At full scale-out:                       260 pods, 445.0 CPU, 1135.0 GiB of memory.
#
#  Postgres: CloudNativePG, 3 instance(s), a 25Gi volume each.
#  ClickHouse: Altinity operator, 2 shard(s) x 2 replica(s) = 4 pods, a 25Gi volume each.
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
  `max_connections` (Health > Postgres).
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

Moving up changes no data: pods, autoscaling and pool sizes follow the new
profile on the next `helm upgrade`. Two things deliberately do not:

- **Built-in database volumes keep their size.** A bigger disk costs more and
  cannot shrink again. The install notes name the setting that grows one in
  place.
- **ClickHouse shards are not added to an existing installation.** Set
  `clickhouseOperator.altinity.cluster.shardsCount` yourself, after reading
  [Increasing ClickHouse shards](../../../Docs/IncreaseClickhouseShards.md).
