# Migrating ClickHouse: Standalone → Altinity Operator

This guide moves an existing OneUptime install from the built-in **standalone
ClickHouse `StatefulSet`** to the **operator-managed** ClickHouse provided by the
bundled [Altinity ClickHouse operator](https://github.com/Altinity/clickhouse-operator).
The chart switches it in two upgrades ([below](#the-chart-switches-it-two-upgrades));
copying the telemetry you already have is optional, and comes after.

> **Why migrate?** The standalone deployment is a single replica — no replication
> and no declarative lifecycle management. The operator adds declarative
> management, rolling upgrades, sharding, and replication (HA) backed by a bundled
> [ClickHouse Keeper](https://clickhouse.com/docs/en/guides/sre/keeper/clickhouse-keeper)
> ensemble. See [Clickhouse.md](./Clickhouse.md) for the operator's day-2
> operations.

> **The one fact that drives this whole guide:** turning the operator on starts
> a **fresh, empty** ClickHouse. It does **not** adopt the standalone's
> PersistentVolume in place. The OneUptime app creates its ClickHouse **schema**
> on startup (its built-in migrations own the table definitions), so a migration
> only has to deal with the **data** — and only if you need to keep history.
> The chart refuses to switch an install whose telemetry is in the `StatefulSet`
> unless the switch goes through `migrateFrom` below (`allowDatabaseLayoutChange`
> lets one upgrade through on purpose).

---

## The chart switches it: two upgrades

Replace `<release>` with your Helm release name (e.g. `oneuptime`) and
`<namespace>` with its namespace. The commands below reuse the values the
release has (`--reset-then-reuse-values`); if you keep your values in a file,
set the same values there and pass the file instead.

**1. Install the operator, and keep OneUptime where it is:**

```bash
helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --reset-then-reuse-values \
  --set clickhouseOperator.altinity.enabled=true \
  --set clickhouseOperator.altinity.migrateFrom=standalone
```

This installs the Altinity operator (its CRDs come with it), the ClickHouse
Keeper, and the password Secret of the new installation. The standalone
`StatefulSet`, its `Service`s and `ConfigMap` stay, and OneUptime keeps using
them. Set the new installation's other `clickhouseOperator.altinity` values now
(`image.tag`, `cluster.replicasCount`, `persistence.size`, ...): the next step
creates it from them.

**2. Switch OneUptime over:**

```bash
helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --reset-then-reuse-values \
  --set clickhouseOperator.altinity.migrateStep=cutover --timeout 30m
```

Before this upgrade applies anything, a Job (`<release>-clickhouse-move`)
creates the `ClickHouseInstallation` `<release>-clickhouse-altinity` and waits
until the operator has set it up and its pods are ready (follow it with
`kubectl logs --namespace <namespace> job/<release>-clickhouse-move -f`). The
upgrade then points OneUptime at it, and OneUptime creates its tables there as
on a new install. From then on, new telemetry goes to the new installation. Ingest
and paging go on throughout: nothing waits for a copy.

The telemetry so far stays in the standalone, which keeps running, with nothing
writing to it any more, until step 3. Copy what you want to keep from it now:
[Keeping history](#keeping-history).

If the operator already runs in the cluster when you start (a first step done
earlier, for instance), both values can go into one upgrade. Otherwise the chart
refuses `migrateStep` until step 1 has installed the operator.

**3. Finish.** Once you have copied what you want to keep, remove both values:

```bash
helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --reset-then-reuse-values \
  --set clickhouseOperator.altinity.migrateFrom= \
  --set clickhouseOperator.altinity.migrateStep=
```

This takes the installation into the release and stops the standalone. Helm
takes the installation over as it runs, without changing it, and records the
values of this upgrade as what it has; so keep `clickhouseOperator.altinity` as
it was in step 2 here, and change it in a later upgrade. An upgrade that changes
the shards, the replicas, the image or the volume's size here is refused, naming
each value, and changes nothing. The standalone's volume stays until you delete
it, which the chart never does:

```bash
kubectl delete pvc --namespace <namespace> data-<release>-clickhouse-shard0-0
```

### If the switch fails

The upgrade fails, and OneUptime stays on the standalone.
`kubectl logs --namespace <namespace> job/<release>-clickhouse-move` says why,
and `kubectl describe chi <release>-clickhouse-altinity` shows the operator's
events. Fix it, then run step 2 again: it goes on with the installation it
created.

### Going back

After step 2, `helm rollback <release> <revision of step 1>` (`helm history
<release>` lists them) puts OneUptime back on the standalone. What OneUptime
wrote to the new installation meanwhile stays there, and running step 2 again
switches back to it. An upgrade that removes `migrateStep` alone is refused, as
it would leave that telemetry out of view; `allowDatabaseLayoutChange: true` lets
it through.

### GitOps (Argo CD, Flux)

Argo CD renders the chart with `helm template`. The steps are values, so it
renders them the same: Argo CD runs the switch as a `PreSync` hook in step 2,
and the installation joins the desired state in step 3. Without a live cluster
to look at, the chart cannot refuse a switch before the operator runs, so the
Job fails with that message instead. Argo CD has no `helm rollback`: with
`gitops: argocd`, the `<release>-storage-sync` `PreSync` hook refuses dropping
`migrateStep` alone once step 2 has finished, just as `helm upgrade` does. To go
back after step 2, set the values of step 1 again together with
`allowDatabaseLayoutChange: true` (remove it again once you either switch back
to step 2 or delete the `ClickHouseInstallation` and turn the operator off).

Flux installs the chart through Helm, so each step runs as its `helm upgrade`
above does, the chart's checks included: set the step's values in Git, and
give the `HelmRelease` a `timeout` as long as step 2's `--timeout`.

---

## What actually changes

Only the connection target and the password secret change — the app keeps using
the `oneuptime` user and the `oneuptime` database, so no application config
changes are required beyond the Helm values above.

|                                     | Standalone (`clickhouse.enabled: true`)               | Operator (`clickhouseOperator.altinity.enabled: true`) |
| ----------------------------------- | ----------------------------------------------------- | ------------------------------------------------------ |
| Workload                            | `StatefulSet/<release>-clickhouse-shard0` (1 replica) | `ClickHouseInstallation/<release>-clickhouse-altinity` |
| App connects to (`CLICKHOUSE_HOST`) | `<release>-clickhouse`                                | `<release>-clickhouse-altinity`                        |
| HTTP port (`CLICKHOUSE_PORT`)       | `8123`                                                | `8123`                                                 |
| Native TCP port                     | `9000`                                                | `9000`                                                 |
| User (`CLICKHOUSE_USER`)            | `oneuptime`                                           | `oneuptime`                                            |
| Database (`CLICKHOUSE_DATABASE`)    | `oneuptime`                                           | `oneuptime`                                            |
| Password secret                     | `<release>-clickhouse` → key `admin-password`         | `<release>-clickhouse-altinity` → key `admin-password` |
| Coordination                        | —                                                     | ClickHouse Keeper `<release>-clickhouse-keeper`        |

Run every command below in the release's namespace (add `-n <namespace>` if it
isn't `default`).

When `clickhouseOperator.altinity.enabled` is `true`, the chart stops rendering
the standalone `StatefulSet`, its `Service`s, and its `ConfigMap`
**regardless of `clickhouse.enabled`** — except while
`clickhouseOperator.altinity.migrateFrom` is set, when they keep running for you
to copy from. The standalone's PVC (`data-<release>-clickhouse-shard0-0`) is
**retained** (it isn't garbage-collected when the StatefulSet stops rendering),
and so is its `<release>-clickhouse` Secret, so your old data survives the
cutover until you delete it.

---

## Keeping history

ClickHouse in OneUptime holds **telemetry** — logs, metrics, traces, and
exceptions. This is append-only, time-series data, often very large, and most of
it ages out under retention/TTL policies anyway. If you can start fresh, skip
this section: step 2 already did everything.

Otherwise copy it after step 2, while the standalone still runs. Budget time and
scratch space in proportion to the standalone's data
([Clickhouse.md](./Clickhouse.md#check-the-size-fo-used-and-free-space-in-clickhouse)).

Both clusters hold each table `<T>` twice, as the schema does on every install
([Clickhouse.md](./Clickhouse.md#cluster-aware-analytics-schema)): the rows in a
replicated local table `<T>Local`, and a `Distributed` table `<T>` over it, which
OneUptime reads and writes.

### Option A — `clickhouse-backup` (recommended for large datasets)

[clickhouse-backup](https://github.com/Altinity/clickhouse-backup) does
full/incremental backups to object storage (S3/GCS/…). Best when you already have
object storage or the dataset is large.

**1. Back up the standalone** (run `clickhouse-backup` as a sidecar, a `Job`, or
manually against `<release>-clickhouse-shard0-0`), then upload to your object
store:

```bash
clickhouse-backup create migration-snapshot
clickhouse-backup upload  migration-snapshot
```

**2. Restore _data only_** into the new installation (OneUptime created the
schema there in step 2, so restore without it to avoid DDL conflicts):

```bash
clickhouse-backup download    migration-snapshot
clickhouse-backup restore --data migration-snapshot
```

`restore --data` attaches the backed-up parts, so the materialized views do not
run over them again. The local tables are replicated: restore on **one** replica
and let ClickHouse replication copy the data to the others. Don't restore the
same parts to every replica, or to more than one shard. (With more than one
shard, all of it lands in that replica's shard;
[Option B](#option-b--remote-insertselect-over-the-network) spreads it by the
sharding key.)

### Option B — `remote()` INSERT…SELECT over the network

No object storage required. The new installation pulls each table's rows from
the standalone, which still runs as `<release>-clickhouse`, with the
[`remote()`](https://clickhouse.com/docs/en/sql-reference/table-functions/remote)
table function.

**1. Open a client on the new installation**, with the passwords of both:

```bash
kubectl get secret <release>-clickhouse -o jsonpath="{.data.admin-password}" | base64 -d          # the standalone's
kubectl get secret <release>-clickhouse-altinity -o jsonpath="{.data.admin-password}" | base64 -d # the new one's
kubectl exec -it svc/<release>-clickhouse-altinity -c clickhouse -- \
  clickhouse-client --user oneuptime --password '<new-password>'
```

**2. List the tables to copy.** Copy each table once, through its `Distributed`
table, and skip the tables a materialized view fills: on the new installation the
views fill them again from the rows you copy, so copying them as well would count
those rows twice.

```sql
SELECT name FROM system.tables
WHERE database = 'oneuptime' AND engine = 'Distributed'
  AND name || 'Local' NOT IN (
    SELECT extract(create_table_query, ' TO oneuptime\\.([A-Za-z0-9_]+)')
    FROM system.tables
    WHERE database = 'oneuptime' AND engine = 'MaterializedView')
ORDER BY name;
```

**3. Copy each table**, data only, from the standalone's local table:

```sql
INSERT INTO oneuptime.<T>
SELECT * FROM remote('<release>-clickhouse:9000', 'oneuptime', '<T>Local', 'oneuptime', '<standalone-password>')
SETTINGS distributed_foreground_insert = 1;
```

For very large tables, copy in partition-sized batches (add a `WHERE` on the
partition key, e.g. `WHERE toYYYYMMDD(time) = 20261201`) so a single `INSERT`
doesn't run out of memory, and so a batch that fails part-way, whose rows stay,
is small and easy to find.

### Verifying the copy

Count the rows of each table you copied, on the standalone and on the new
installation:

```sql
-- On the standalone, through remote() from the new installation:
SELECT count() FROM remote('<release>-clickhouse:9000', 'oneuptime', '<T>Local', 'oneuptime', '<standalone-password>');
-- On the new installation:
SELECT count() FROM oneuptime.<T>;
```

The new installation also holds what OneUptime wrote since the switch, so it
should show at least as many rows. A table that shows fewer was not copied
completely. (Tables that merge rows, `ReplacingMergeTree` and
`AggregatingMergeTree`, can show fewer on either side once background merges
have run.)

---

## Switching by hand

The chart's two upgrades are the way to go. To switch in one upgrade instead,
and start empty, turn the standalone off and the operator on, and let the layout
guard through for that one upgrade:

```bash
helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --reset-then-reuse-values \
  --set clickhouse.enabled=false \
  --set clickhouseOperator.altinity.enabled=true \
  --set allowDatabaseLayoutChange=true
```

On a cluster that does not serve the Altinity operator's API yet
(`kubectl get crd clickhouseinstallations.clickhouse.altinity.com` finds
nothing), the operator's CRDs arrive in a hook of this upgrade, after Helm has
mapped its objects. So in exactly that upgrade the chart applies the
`ClickHouseInstallation` in a `post-upgrade` hook, once the API serves it, and
the next upgrade takes it into the release. With `migrate.hook: true` the
migrate Job runs after the upgrade too, as the ClickHouse it waits for comes
with it. The standalone stops in this upgrade, so
[Option B](#option-b--remote-insertselect-over-the-network) needs it running
again from its volume first.

---

## Rollback

With the chart's switch, see [Going back](#going-back). After switching by
hand, and until you delete the old PVC, the standalone data is intact. The
telemetry OneUptime writes is in the operator's installation now, so the chart
refuses to switch back unless `allowDatabaseLayoutChange` lets that one upgrade
through:

```bash
helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --reset-then-reuse-values \
  --set clickhouseOperator.altinity.enabled=false \
  --set clickhouse.enabled=true \
  --set allowDatabaseLayoutChange=true
```

The app reconnects to `<release>-clickhouse`. (Telemetry ingested into the
operator installation after cutover won't be on the standalone.)

---

## After cutover / cleanup

1. **Confirm health** of the installation and Keeper:
   ```bash
   kubectl get chi <release>-clickhouse-altinity -o wide
   kubectl get pods -l app.kubernetes.io/component=clickhouse-keeper
   ```
2. **Tune replication/sharding** — `clickhouseOperator.altinity.cluster.replicasCount`
   for HA, `shardsCount` for horizontal scale. Scaling is online; see
   [Clickhouse.md](./Clickhouse.md).
3. **Set up backups** — the operator has no built-in snapshot backup; schedule
   [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) going
   forward.
4. **Decommission the standalone** once you're confident: delete the retained PVC
   to reclaim storage.
   ```bash
   kubectl delete pvc data-<release>-clickhouse-shard0-0
   ```
   You can also delete the old `<release>-clickhouse` secret if nothing else
   references it.

---

## See also

- [Clickhouse.md](./Clickhouse.md) — operator day-2 operations: replication,
  sharding, Keeper sizing / bring-your-own ZooKeeper, and backups.
- OneUptime Helm chart [README](../Public/oneuptime/README.md) —
  `clickhouseOperator` configuration reference.
