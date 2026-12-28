# ClickHouse Disk

ClickHouse keeps all of a server's telemetry: its logs, metrics, traces, exceptions and profiles. When one of its disks fills, ClickHouse stops saving telemetry. OneUptime checks every ClickHouse disk every five minutes, and tells the master admins before one fills.

:::cards
- [What you are told](#what-you-are-told): An email, then an outage notification.
- [When it fills](#when-it-fills): The forecast, and each disk's last 30 days.
- [Change or turn off the notification](#change-or-turn-off-the-notification): One switch on the ClickHouse page.
- [Give ClickHouse more room](#give-clickhouse-more-room): A bigger disk, or less telemetry.
- [Automatic pruning](#automatic-pruning): Delete the oldest telemetry to make room.
- [Set them from your configuration](#set-them-from-your-configuration): Helm values or `config.env`, for a new server.
- [When ClickHouse refuses telemetry](#when-clickhouse-refuses-telemetry): Read-only tables, and Keeper.
- [Telemetry past its retention](#telemetry-past-its-retention): What ClickHouse should have deleted, and how to free it.
:::

## What You Are Told

The fullest disk counts: on a cluster, that is the fullest disk of any shard or replica. So does a disk forecast to fill within 14 days, however full it is: see [When it fills](#when-it-fills).

| Disk used | What happens |
| --- | --- |
| 80%, the notification threshold | **OneUptime Health > Capacity** shows **ClickHouse disk** as near its limit, with the setting that gives it more room. Every master admin gets an email. |
| Forecast to fill within 14 days | The same as at the threshold. The email says when the disk fills. |
| Forecast to fill within 3 days | Every master admin gets the second email, marked critical. |
| 90% | Every master admin gets the second email, marked critical, and an outage notification by push and SMS, through the channels chosen under **OneUptime Health > Outage Notifications** in the Admin Dashboard. |
| 5 points under the threshold (75%) | Healthy again. The next time the disk fills, you are told again. |
| Under 85% after an outage notification | An outage notification says the disk has room again. |

Each email goes out once. The outage notification that the disk has room again goes out within 5 minutes, and any other at most once an hour.

This is on for every server, new or upgraded. A server upgraded from a release that had it off turns it on: see [Upgrading](/docs/installation/upgrading#other-changes-in-18).

## When It Fills

OneUptime forecasts when each ClickHouse disk fills from what ClickHouse already knows: what a day of telemetry takes on the disk, over the last seven complete days, and how long a day of it stays before its retention deletes it. So a disk still filling up to what its retention keeps is not said to fill: telemetry kept 15 days stops growing the disk once its first day is deleted. The forecast covers telemetry alone. What else grows on the disk, such as PostgreSQL, images and backups on Docker Compose, counts in how full the disk is, and so in the emails at 80% and 90%.

- **OneUptime Health > Capacity** and **OneUptime Health > ClickHouse** show each disk's last 30 days, and say when it fills, such as "At 40 GB a day, it fills in about 5 days", or where its telemetry stops growing, such as "Telemetry stops growing at its retention. The disk then holds about 480 GB of 500 GB, if nothing else on it grows".
- **OneUptime Health > Capacity**, under **Capacity plan**, says whether the disk has room for half again as much as its data settles at, and the size that does: with the `helm upgrade` that sets it on Kubernetes, or as the size to grow the server's disk to on Docker Compose.
- A disk forecast to fill within 14 days is near its limit, however full it is: every master admin gets the email, which says when it fills, and OneUptime Health shows a **ClickHouse disk** finding with the day. Within 3 days, they get the second email, marked critical, and the finding is one to fix. The outage notification by push and SMS still goes out at 90% used.
- A new server says there is not enough history yet: the forecast needs three days of telemetry on the disk.
- Where ClickHouse's parts cannot be read, such as on a node that does not answer, the forecast reads the disk's own samples instead: the median of its changes from one day to the next over the last two weeks.
- A table that holds telemetry ClickHouse should have deleted is forecast to keep all of it, since its retention is not being applied: see [Telemetry past its retention](#telemetry-past-its-retention).

OneUptime keeps a sample of each disk, and of each other limit on the Capacity page, once an hour, for 400 days. The Workers delete older ones.

To give a disk that fills more room, on Kubernetes raise `clickhouse.persistence.size` (`clickhouseOperator.altinity.persistence.size` with the Altinity operator) and run `helm upgrade`. On Docker Compose, grow the disk of the server it runs on. Or keep less telemetry: see [Give ClickHouse more room](#give-clickhouse-more-room).

## Change or Turn Off the Notification

:::steps
### Open the ClickHouse page
In the Admin Dashboard, open **OneUptime Health**, then **ClickHouse**.

### Edit the capacity policy
Select **Edit capacity policy**. Turn **Notify on high capacity** off, or change **Notification threshold (%)**, then save.
:::

- Turned off, no email and no outage notification is sent about ClickHouse's disk. **OneUptime Health > Capacity** still shows how full it is.
- With a threshold above 90%, the second email and the outage notification go out at the threshold instead.

## Give ClickHouse More Room

| Install | What to do |
| --- | --- |
| Kubernetes (Helm) | Raise `clickhouse.persistence.size`, or `clickhouseOperator.altinity.persistence.size` with the Altinity operator, and run `helm upgrade`. The chart grows the volume in place when its storage class allows it. |
| Docker Compose | Grow the disk of the server Docker Compose runs on. ClickHouse keeps its data in the `clickhouse` volume, on that disk. |
| Any | Keep less telemetry: lower its retention under **Project Settings > Telemetry & APM > Data Retention**. See [Data Retention](/docs/telemetry/data-retention). |

## Automatic Pruning

Automatic pruning is off unless you turn it on, on the ClickHouse page.

When it is on, OneUptime permanently deletes the oldest telemetry partitions across the cluster once a disk reaches the pruning trigger (90% unless changed), until every disk is back to the pruning target (80% unless changed). Deleted telemetry cannot be brought back unless you have a backup.

Each run is in **OneUptime Health > Health log**, with how much of the space used on the fullest disk was telemetry. When most of it was something else, as on Docker Compose with PostgreSQL, images and backups on the same disk, pruning may never reach its target: [put OneUptime's data on its own disk](/docs/installation/docker-compose#put-oneuptimes-data-on-its-own-disk), or remove the images of earlier releases with `npm run cleanup`.

## Set Them From Your Configuration

A server installed from Helm or Docker Compose can start with these settings already made. Set them in the Helm chart's `clickhouseCapacity` values, or in `config.env` for Docker Compose:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm value | `config.env` | What it takes |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` or `false`. On unless `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | A whole percent from 1 to 100. 80 unless set |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` or `false`. Off unless `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | A whole percent from 1 to 100. 90 unless set |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | A whole percent from 1 to 100, lower than the trigger. 80 unless set |

- They are read once, when the server is new. From then on the ClickHouse page holds the settings and shows the ones in force.
- A value changed in the configuration later is not applied. Change it on the page.
- Each value is checked as the page checks it. One that would be refused, such as a target above the trigger, is left out, and the server's log says why. The others are still set.
- Leave a value empty to keep OneUptime's default.

## When ClickHouse Refuses Telemetry

Every ClickHouse table OneUptime keeps telemetry in is replicated, and ClickHouse Keeper coordinates it, on a single server too. There, Keeper runs inside ClickHouse and keeps its log on ClickHouse's disk, so a full disk can stop Keeper. A table whose Keeper session is lost turns read-only, and ClickHouse refuses every insert into it while it still answers. OneUptime Health's overview, and `npm run doctor`, say so:

| Finding | What it means |
| --- | --- |
| **ClickHouse refused inserts** | In the last 10 minutes ClickHouse refused telemetry, and says why: `NOT_ENOUGH_SPACE` (a full disk), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` or `NO_ZOOKEEPER` (Keeper), `AUTHENTICATION_FAILED` (it no longer takes OneUptime's ClickHouse password). It also says whether OneUptime has kept that telemetry, to save it once ClickHouse takes it, or whether it was not saved. |
| **ClickHouse read-only tables** | The tables ClickHouse holds read-only, by name. |
| **ClickHouse Keeper** | ClickHouse cannot reach Keeper. |
| **ClickHouse distributed inserts** | Telemetry ClickHouse holds for its shards and could not send on, with the table. |

Run the statements below in `clickhouse-client`, and read ClickHouse's log for the error, on your install:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Use your release's name for `my-oneuptime`. With the Altinity operator, `kubectl get pods` lists its ClickHouse and Keeper pods.
:::

To bring read-only tables back:

:::steps
### Give ClickHouse room
If a disk is full, [give ClickHouse more room](#give-clickhouse-more-room) first.

### Check Keeper
On a single server, Keeper is ClickHouse itself: read ClickHouse's log for the Keeper error. With the Altinity operator, check the `<release>-clickhouse-keeper` pods.

### Restart the read-only tables
In `clickhouse-client`, list them, then restart each one:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

If ClickHouse says a table's metadata in Keeper is lost, run `SYSTEM RESTORE REPLICA` on it instead.
:::

For telemetry held for the shards, read why it could not be sent on:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

Fix what `last_exception` names, such as a shard that is down, a read-only table or a full disk. ClickHouse then sends the files by itself; `SYSTEM FLUSH DISTRIBUTED` on the table sends them at once.

## Telemetry Past Its Retention

ClickHouse deletes telemetry past its retention in its background merges: a day's rows of one retention go together, at the first midnight after their retention ends. Merges cannot run on a nearly full disk, and a failed mutation can hold them up. Then the telemetry stays, and the disk fills faster than the retention settings allow.

OneUptime Health says so when ClickHouse still keeps telemetry it should have deleted at least two days ago, with the tables, their partitions and the size. **OneUptime Health > ClickHouse** shows how much of ClickHouse's disks it takes, every replica's copy counted, as **Past retention**.

- A partition counts only when all of it is past its retention, on every node. A day that still holds telemetry within its retention, on any shard, does not.
- It is read from ClickHouse's parts, on every node. While a node does not answer, **Past retention** shows a dash: it cannot be told.

Run the statements below in `clickhouse-client`, on your install:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Use your release's name for `my-oneuptime`. With the Altinity operator, `kubectl get pods` lists its ClickHouse and Keeper pods.
:::

To free that room:

:::steps
### Let ClickHouse merge
If a disk is nearly full, [give ClickHouse more room](#give-clickhouse-more-room). Then, in `clickhouse-client`, look for a mutation that failed, and fix or kill it:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### Apply the retention
Have ClickHouse apply the retention to each partition OneUptime Health names, oldest first. It shows the command for the oldest, with your database and cluster, such as:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

It deletes only the rows past their retention. Follow it in `system.mutations` until it is done:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### Or drop the partition
To free the room at once, drop the partition instead, on every node. `max_partition_size_to_drop = 0` lifts ClickHouse's guard against dropping a partition over 50 GB, for this statement only:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## Next Steps

:::cards
- [Sizing](/docs/installation/sizing): How much disk ClickHouse needs.
- [Data Retention](/docs/telemetry/data-retention): How long telemetry is kept.
:::
