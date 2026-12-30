### Clickhouse Ops

To access clickhouse use port forwarding in kubernetes

```
kubectl port-forward --address 0.0.0.0 service/oneuptime-oneuptime 8123:8123
```

then you should be able to access from the localhost and port 8123

```
# Username for Postgres user is `oneuptime`
echo $(kubectl get secret --namespace "default" oneuptime-clickhouse -o jsonpath="{.data.admin-password}" | base64 -d)
```

Important: Please ignore % in the end of the password output.

### Basic Ops Queries

#### Check Size of Tables in Clickhouse

```sql
SELECT
    database,
    table,
    formatReadableSize(sum(data_compressed_bytes) AS size) AS compressed,
    formatReadableSize(sum(data_uncompressed_bytes) AS usize) AS uncompressed,
    round(usize / size, 2) AS compr_rate,
    sum(rows) AS rows,
    count() AS part_count
FROM system.parts
WHERE (active = 1) AND (database LIKE '%') AND (table LIKE '%')
GROUP BY
    database,
    table
ORDER BY size DESC;
```

#### Check the size fo used and free space in Clickhouse

```sql
SELECT
    d.name AS disk_name,
    formatReadableSize(d.free_space) AS free_space,
    formatReadableSize(d.total_space) AS total_space,
    formatReadableSize(d.total_space - d.free_space) AS used_space,
    round((d.total_space - d.free_space) / d.total_space * 100, 2) AS used_percent
FROM system.disks d
ORDER BY used_percent DESC;
```

### Get List of queries running in Clickhouse

```sql
SELECT
*
FROM system.processes
ORDER BY elapsed DESC;
```

#### Kill a query in Clickhouse

```sql
KILL QUERY WHERE query_id = 'your_query_id';
```

#### Get size of avg row in bytes by table.

```
SELECT
  c.table,
  sum(c.data_uncompressed_bytes) AS total_uncompressed_bytes,
  t.total_rows,
  sum(c.data_uncompressed_bytes) / t.total_rows AS avg_uncompressed_row_size_bytes
FROM system.columns c
JOIN system.tables t
  ON c.database = t.database AND c.table = t.name
WHERE c.database = 'oneuptime'
GROUP BY c.table, t.total_rows
ORDER BY avg_uncompressed_row_size_bytes DESC;
```

### Operator-managed ClickHouse with the Altinity operator (optional)

By default OneUptime runs ClickHouse as a single-replica `StatefulSet` (no
replication or declarative lifecycle management). You can instead run ClickHouse
under the [Altinity ClickHouse operator](https://github.com/Altinity/clickhouse-operator),
which adds declarative management, rolling upgrades, sharding, and replication
(HA) via a bundled [ClickHouse Keeper](https://clickhouse.com/docs/en/guides/sre/keeper/clickhouse-keeper)
ensemble.

Enabling it is a single switch. The Altinity operator is **bundled** as a chart
dependency and installed together with the release. The config lives in a
self-contained, top-level `clickhouseOperator` object (**not** nested under
`clickhouse`); `altinity` is nested so other operators can be added later:

```yaml
# values.yaml
clickhouseOperator:
  altinity:
    enabled: true # turns on the operator + an operator-managed CHI + Keeper
    image:
      tag: "25.3" # pin a ClickHouse version for production
    cluster:
      shardsCount: 1
      replicasCount: 2 # 2 = HA (needs the bundled Keeper, on by default)
```

On a new install, `highAvailability: true` does the same with
`replicasCount: 2`, and runs PostgreSQL on its operator too
([High availability](../Public/oneuptime/docs/databases.md#high-availability)).

When `clickhouseOperator.altinity.enabled` is `true`:

- The built-in `StatefulSet`, its `Service`s and `ConfigMap` are **not** rendered
  (regardless of `clickhouse.enabled`; the operator path takes precedence),
  except while `clickhouseOperator.altinity.migrateFrom` switches OneUptime off
  them ([below](#migrating-existing-statefulset-data-into-the-operator)).
- A `ClickHouseInstallation` (CHI) named `<release>-clickhouse-altinity` is created.
- The app connects as the `oneuptime` user to the root CHI service
  `<release>-clickhouse-altinity` on port `8123`, using the password in the
  `<release>-clickhouse-altinity` secret (auto-generated, or set
  `clickhouseOperator.altinity.auth.password`). The password is preserved across
  upgrades.
- A bundled ClickHouse Keeper ensemble (`<release>-clickhouse-keeper`, 3 nodes by
  default) is created to coordinate replication.

Read the ClickHouse user password:

```
echo $(kubectl get secret --namespace "default" oneuptime-clickhouse-altinity -o jsonpath="{.data.admin-password}" | base64 -d)
```

> **Bundled-operator caveats.** The Altinity operator is cluster-scoped and owns
> the ClickHouse CRDs (`ClickHouseInstallation`, etc.), installed via Helm hooks.
> Do **not** enable the bundled operator in more than one OneUptime release in the
> same cluster (they would fight over the CRDs/RBAC). If you already run the
> Altinity operator cluster-wide, do not use the bundled mode. Tune the operator
> itself under the top-level `altinity-clickhouse-operator:` values.

#### The operator's own password

The operator manages ClickHouse with a user of its own, `clickhouse_operator`,
which ClickHouse lets in only from the operator's pod. Its credentials are the
Secret `<release>-altinity-clickhouse-operator`, which this chart renders (the
operator chart's own `secret.create` is left `false`, because its Secret gives
every installation the same password):

- A new install gets a random password, kept on every upgrade.
- An installation that already has the Secret keeps the password in it: the
  running operator, and every ClickHouse it manages, hold that one. When it is
  still the password the operator chart ships (`clickhouse_operator_password`),
  `helm upgrade` prints how to change it.
- A password set as `altinity-clickhouse-operator.secret.password` replaces it.
  `helm template`, which Argo CD renders the chart with, cannot read the stored
  Secret, so it would make a new password on every render: with Argo CD, set
  `gitops: argocd`, which makes the password in the cluster instead, or set one
  here.

To change the password, set `altinity-clickhouse-operator.secret.password` to a
long random value (`openssl rand -hex 32` makes one), run `helm upgrade`, then
restart the operator:

```
kubectl rollout restart deployment/<release>-altinity-clickhouse-operator --namespace <namespace>
```

The operator reads its password only when it starts. Started on a new pod, it
reconciles every `ClickHouseInstallation` it manages, which gives ClickHouse the
new password.

#### Replication, sharding, and scaling

- **Replication (HA)** — `clickhouseOperator.altinity.cluster.replicasCount` is the
  number of copies of each shard. `replicasCount: 2` keeps two replicas (HA);
  the operator points them at the Keeper ensemble for `ReplicatedMergeTree`
  coordination and automatic recovery. Scaling is online: change the count and
  `helm upgrade`.
- **Sharding** — `clickhouseOperator.altinity.cluster.shardsCount` distributes data
  across shards for horizontal scale.
- **Keeper** — the bundled `keeper` (3-node quorum by default) is required for
  `replicasCount > 1`. Set `keeper.replicas: 1` for dev/non-HA, or `5` for a larger
  quorum. To use an existing ZooKeeper/Keeper instead, set
  `clickhouseOperator.altinity.zookeeper.nodes` (this disables the bundled Keeper).

Step-by-step runbooks (prerequisites, verification queries, and the data-movement
caveats for each):

- [Adding shards (horizontal scale)](./IncreaseClickhouseShards.md) — note that
  existing data is **not** rebalanced onto new shards.
- [Adding replicas (HA)](./IncreaseClickhouseReplicas.md) — new replicas
  auto-populate their copy of existing data via Keeper.

Inspect the installation and Keeper:

```
kubectl get chi <release>-clickhouse-altinity -o wide
kubectl get pods -l app.kubernetes.io/component=clickhouse-keeper
```

#### Cluster-aware analytics schema

A multi-node ClickHouse only stays consistent if the application's tables are
actually replicated/distributed. OneUptime's analytics tables default to plain
`MergeTree` (no replication); pointing reads at several un-synced nodes makes a
span/trace visible only on the fraction of reads that hit the node holding it
(the "Span not found" / "No spans found" symptom).

OneUptime therefore ALWAYS runs the analytics schema as a sharded + replicated
cluster — there is no single-node code path. A single node is a "cluster of one"
(1 shard, 1 replica) backed by an **embedded** ClickHouse Keeper: the built-in
StatefulSet ships the embedded Keeper + a 1-node `oneuptime` cluster in
`clickhouse.configuration` (a `config.d` drop-in), the operator path uses its
bundled Keeper ensemble + CHI cluster, and an external ClickHouse must provide its
own Keeper + cluster (`externalClickhouse.clusterName`). `CLICKHOUSE_CLUSTER_NAME`
(default `oneuptime`) only selects WHICH cluster to target. For every analytics
table `<T>` the schema-sync creates:

- a **local** table `<T>Local` — `ReplicatedMergeTree` / `ReplicatedAggregatingMergeTree`,
  created `ON CLUSTER`, so each shard's replicas hold a consistent copy of that
  shard's data (coordinated by Keeper);
- a **Distributed** table `<T>` (the name the app reads, and writes once there is
  a second shard) — `Distributed('<cluster>', <db>, <T>Local, <shardingKey>)`.
  Reads scatter-gather across shards; writes route by the sharding key.

With one shard there is nothing to route, and the app writes straight into
`<T>Local`: it knows a batch it has stored before, so one that the app sends again,
because no answer came, is there once. The app asks ClickHouse for its shards once
a minute.

The sharding key is **per-table**, chosen to be high-cardinality (so a big tenant
spreads evenly across shards) and to co-locate what you read together — spans by
`traceId`, metrics by series (`projectId, name, primaryEntityId`), exceptions by
`fingerprint`, etc. (`projectId` is deliberately NOT used — too few projects, so it
would hotspot one shard for a big tenant.) Override globally with
`clickhouseOperator.altinity.cluster.shardingKey`. Materialized views are created
`ON CLUSTER`, aggregating per-shard from the local source into the local target;
reads go through the target's Distributed wrapper.

A single node is not a special case — it is a 1-shard/1-replica cluster with an
embedded Keeper, so it uses the exact same `ReplicatedMergeTree` + `Distributed`
schema. There is no plain-`MergeTree` mode.

**Converting existing data.** On a fresh operator install the tables are created
in the cluster layout from the start (nothing to convert). If the operator-managed
ClickHouse already holds data in plain `MergeTree` tables (e.g. it was scaled to
multiple nodes before this layout existed), the `ConvertAnalyticsTablesToCluster`
data-migration converts each table **in place** on boot: it renames the legacy
`<T>` to `<T>_preclustered`, creates the local + Distributed tables, then
`INSERT … SELECT FROM cluster(<cluster>, …, <T>_preclustered)` to re-shard and
replicate the rows (reading from **every** node, so data that was split across
nodes is reunified), verifies the row count, and only then drops the backup. It is
idempotent and conservative — a backup is never dropped on a row-count shortfall.

> Run conversions in a maintenance window: the copy streams the whole dataset
> through one coordinator node and can take a while on large tables. The
> `*_preclustered` backups preserve the legacy data until the copy is verified.

#### Backups (operator mode)

The Altinity operator has **no built-in snapshot backup** (unlike the Postgres /
CloudNativePG path). For backups, use
[clickhouse-backup](https://github.com/Altinity/clickhouse-backup) (full/incremental
backups to object storage), run as a sidecar or CronJob against the CHI pods. The
operator defines the system-log tables with a bounded (~30-day) TTL `<engine>`, and the
chart additionally disables `processors_profile_log` by default (see
`clickhouseOperator.altinity.files`), so they do not grow unbounded.

#### Migrating existing StatefulSet data into the operator

Turning on `clickhouseOperator.altinity.enabled` bootstraps a **fresh, empty**
ClickHouse — it does not copy data from the existing `StatefulSet`. On an
install whose telemetry is there, set `clickhouseOperator.altinity.migrateFrom:
standalone` with it: the first upgrade installs the operator and keeps OneUptime
on the `StatefulSet`, and the second (`migrateStep: cutover`) creates the CHI and
switches OneUptime over to it. The old `StatefulSet` keeps running until you
remove `migrateFrom`, so you can copy its telemetry into the new CHI with
`clickhouse-backup` or `INSERT ... SELECT` from `remote(...)` in between. See
[Migrating ClickHouse: Standalone → Altinity Operator](./MigrateClickhouseStandaloneToOperator.md).

#### Troubleshooting: migration fails with "Distributed DDL task ... is not finished on N of M hosts" (code 159, TIMEOUT_EXCEEDED)

Every schema statement runs `ON CLUSTER`: the initiator enqueues the DDL in
Keeper (`/clickhouse/<chi>/task_queue/ddl/query-NNNNNNNNNN`) and waits up to
`distributed_ddl_task_timeout` (default 180s) for every host to confirm. Each
host's DDLWorker processes that queue **sequentially**, so hosts that are
healthy but backed up (a slow earlier DDL, heavy merges/mutations, hundreds of
queued tasks) simply have not reached the task yet — that is exactly what
`(0 of them are currently executing the task, 0 are inactive)` means. The task
stays queued and every host executes it in the background. It can still be
lost if a host lags too long: the queue cleaner evicts a task after
`task_max_lifetime` (one week by default) **or** once it falls more than
`max_tasks_in_queue` (default 1000) entries behind the newest — so a wedged
host on a DDL-heavy cluster can permanently miss it. The end-of-run check
below is what catches that.

OneUptime sends what it runs `ON CLUSTER`, in the migrations and in its jobs,
with `distributed_ddl_output_mode = null_status_on_timeout`
(requires ClickHouse >= 21.4), so a slow host degrades to an unconfirmed (NULL)
status instead of aborting the run, while a real DDL failure on any host that
executed within the window still fails loudly. A host that times out and then
fails in the background reports nothing to the client — which is why the migrate
Job ends by checking `system.distributed_ddl_queue` and **logging a warning**
with the unfinished-task count and the hosts when the cluster has not converged. Watch the
Job logs for that warning; a count that never drops means the queue is wedged.

A server that starts while a host is down uses the others, and says in its log
how many of the hosts answer. What changes meanwhile waits in the queue for the
host.

All schema DDL is idempotent (`IF NOT EXISTS` / `CREATE OR REPLACE`), so
re-running the migrate Job is safe for the schema — but a re-run enqueues new
tasks *behind* whatever is blocking the queue, and if a Distributed wrapper
needs re-creating while ingestion is live, in-flight async inserts buffered
against the old table UUID can error on flush (prefer a quiet window when
wrappers are involved). On repeated timeouts diagnose the queue instead of
just retrying:

```sql
-- Unfinished tasks per host; the OLDEST unfinished entry is the head-of-line blocker.
SELECT entry, host, status, exception_code, exception_text, query_duration_ms
FROM system.distributed_ddl_queue
WHERE status != 'Finished'
ORDER BY entry ASC;

-- What every host is busy with (DDL waits for merges/mutations on the same
-- table; system.merges/system.mutations alone only show the connected host).
SELECT * FROM clusterAllReplicas('oneuptime', system.merges);
SELECT * FROM clusterAllReplicas('oneuptime', system.mutations) WHERE NOT is_done;

-- Every host must recognize itself in the cluster (is_local = 1 on its own row),
-- and the cluster must not list dead/removed hosts the initiator waits on forever.
SELECT host_name, host_address, is_local, errors_count
FROM system.clusters
WHERE cluster = 'oneuptime';
```

(The admin health endpoint surfaces the same signals under
`clusterHealth.distributedDdlQueue`.)

Remediation, in order of preference:

1. **Wait, then re-run the migrate Job** — if the queue is merely slow, the
   original task completes in the background and the re-run is a fast no-op.
2. **Unblock the head of the queue** — wait out (or kill) the merge/mutation the
   oldest task is stuck behind; if a host never picks up tasks, check that its
   DDLWorker thread is alive (restart the server pod) and that `is_local` /
   hostname resolution is correct.
3. **Give confirmation more time** — set
   `migrate.clickhouseDistributedDdlTaskTimeoutSeconds` (wired to the
   `CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS` env var, default 180)
   when you prefer the Job to block until every host confirms rather than
   proceeding on background execution. Use a finite value: the app scales its
   client-side socket ceiling along with it, but a negative ("wait forever")
   value is still cut off by that ceiling (30-minute floor), failing with a
   less useful socket timeout instead.
4. **Manually clear a wedged task** (last resort) — run the stuck statement
   directly on the lagging hosts *without* `ON CLUSTER`, then remove the task
   znode with `clickhouse-keeper-client` so the queue advances.
