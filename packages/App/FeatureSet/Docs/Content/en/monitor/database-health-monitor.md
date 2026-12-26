# Database Health Monitor

The Database Health Monitor connects to PostgreSQL, MySQL, or Microsoft SQL Server on a schedule and reports the server's own health signals — connection headroom, blocked sessions, replication lag, cache hit ratio, database size, transaction ID wraparound, and thirty-odd more — so you can alert on them the same way you alert on a website being down.

You write no SQL. The probe runs a fixed set of read-only catalog queries chosen by engine, and reports a small set of named numbers.

:::cards
- [Create a monitoring user](#create-a-monitoring-user): The grants each engine needs. This is the step that matters most.
- [Create the monitor](#create-a-database-health-monitor): Point a probe at the database and pick what to collect.
- [Metrics collected](#metrics-collected): Every series, with the engines that report it.
- [Set up criteria](#setting-up-criteria): Alert on connections, blocking, lag and wraparound.
:::

## Database Health or SQL Query?

The two database monitor types answer different questions and are meant to be used together.

| | Database Health | [SQL Query](/docs/monitor/sql-monitor) |
|---|---|---|
| Question it answers | "Is the database itself healthy?" | "Is my data what I expect it to be?" |
| Query | Built in, per engine, read-only | Yours |
| Reports | Named numeric metrics (see [Metrics collected](#metrics-collected)) | Row count, scalar value, first row, execution time |
| Typical alert | Connections used above 90% | Cancelled orders above 50 in the last five minutes |
| Grants needed | Statistics/DMV read access — see [Create a monitoring user](#create-a-monitoring-user) | `SELECT` on the tables your query touches |

If you want to alert on a business condition, use the SQL Query Monitor. If you want to know that the server is running out of connections before the business condition ever gets a chance to fail, use this one.

## Supported databases

| Database | Default port |
|---|---|
| **PostgreSQL** | `5432` |
| **MySQL** | `3306` |
| **Microsoft SQL Server** | `1433` |

Azure SQL Database and Azure SQL Managed Instance connect as **Microsoft SQL Server**. They take different grants — see [Create a monitoring user](#create-a-monitoring-user).

PostgreSQL- and MySQL-compatible engines that speak the same wire protocol usually work, but they may expose fewer statistics views, in which case the affected metrics are reported as unavailable rather than collected. Only the three engines above are officially tested.

Every database your applications, clusters and hosts use — these three engines and many more — also gets its own page with its engine metrics, logs and the services calling it: see [Databases](/docs/telemetry/databases). When the host and port a Database Health monitor connects to is one of a database's endpoints, the monitor's alerts and incidents also appear on that database's page (see [Alerts on a database](/docs/telemetry/databases#alerts-on-a-database)).

## How it works

On every check, a probe:

1. Connects to the database with the credentials you configure.
2. Runs one lightweight probe query. **This is the only statement whose failure can take the monitor offline.**
3. Runs the catalog queries for each enabled [metric group](#metric-groups), one at a time, each under a statement timeout.
4. Reports the numbers it collected, plus a note for each group it could not collect and why.

```mermaid title="One check, and the only step that can take the monitor offline"
flowchart TB
    connect["Connect to the database"] --> probe{"Probe query OK?"}
    probe -->|No| offline["Monitor offline"]
    probe -->|Yes| groups["Run each metric group"]
    groups --> group{"Group collected?"}
    group -->|Yes| metrics["Metrics reported"]
    group -->|No| issue["Metrics absent,<br/>issue noted"]
    metrics --> criteria["Criteria evaluated"]
    issue --> criteria
```

Only named numeric aggregates are sent to OneUptime. No query text, no rows from your tables, and no schema names leave your network — the queries read the engine's own statistics views (`pg_stat_activity`, `performance_schema.global_status`, `sys.dm_exec_sessions` and friends), never your data.

Because the check runs from a probe, the database only needs to be reachable from the probe. Put a [custom probe](/docs/probe/custom-probe) inside your network and OneUptime never needs a route to the database at all.

## Before you begin

- A **probe** with network access to the database host and port. Use a OneUptime-hosted probe if the database is reachable from the internet, or a [custom probe](/docs/probe/custom-probe) inside your network if it is not.
- A **monitoring user**, created as described in the next section, and its connection details.

## Create a monitoring user

**This is the most important step.** The monitor reads statistics views that ordinary logins are not allowed to see, and the failure mode of an under-privileged login is not always an error — on PostgreSQL it is a wrong answer. Create a dedicated login with exactly these grants and nothing else.

### PostgreSQL

```sql
CREATE USER oneuptime_health WITH PASSWORD 'a-strong-password';
GRANT CONNECT ON DATABASE mydb TO oneuptime_health;
-- The one grant that matters. Without it, see the note below.
GRANT pg_monitor TO oneuptime_health;
```

`pg_monitor` is a built-in role (PostgreSQL 10 and later) that grants read access to the statistics and monitoring views. It grants no access to your tables.

> [!IMPORTANT]
> **Why `pg_monitor` is not optional on PostgreSQL.** Without it, `pg_stat_activity` does not fail — it succeeds and returns only the monitoring session's own row. Connection counts would read `1`, blocked sessions `0`, and replication lag `0`, forever, on a server that is actually on fire. So the probe checks **before** it runs those queries that the login is a member of `pg_monitor` (or `pg_read_all_stats`), or a superuser. When it is none of these, the probe reports the **Connections**, **Activity** and **Locks and Blocking** groups as unavailable with the `GRANT` you need. Reporting nothing is the honest answer; reporting `1` is not.

On a managed service where `pg_monitor` is unavailable, `pg_read_all_stats` covers the same views. On Amazon RDS, `GRANT rds_superuser` is not needed — `GRANT pg_monitor TO oneuptime_health;` works as a member of `rds_superuser`.

### MySQL

```sql
CREATE USER 'oneuptime_health'@'%' IDENTIFIED BY 'a-strong-password';
-- INNODB_TRX (open transactions, longest query) and replication status.
GRANT PROCESS, REPLICATION CLIENT ON *.* TO 'oneuptime_health'@'%';
-- Status counters, server variables, and lock waits.
GRANT SELECT ON performance_schema.* TO 'oneuptime_health'@'%';
-- Database size: information_schema.TABLES only shows tables the login can see.
GRANT SELECT ON mydb.* TO 'oneuptime_health'@'%';
FLUSH PRIVILEGES;
```

MySQL's `performance_schema` must be enabled (`performance_schema = ON`, the default since 5.6). When it is off, the **Connections**, **Throughput** and **Locks and Blocking** groups report as unavailable and the fix is a server restart, not a grant.

### Microsoft SQL Server and Azure SQL Managed Instance

```sql
-- A server-level grant only runs while the current database is master.
USE master;
CREATE LOGIN oneuptime_health WITH PASSWORD = 'a-strong-password';
-- Every DMV the monitor reads. On SQL Server 2022 and later,
-- VIEW SERVER PERFORMANCE STATE alone is also enough.
GRANT VIEW SERVER STATE TO oneuptime_health;

USE mydb;
CREATE USER oneuptime_health FOR LOGIN oneuptime_health;
```

Run from any other database, `GRANT VIEW SERVER STATE` fails with Msg 4621, "Permissions at the server scope can only be granted when the current database is master".

> [!WARNING]
> **Read access to your tables is not enough.** A login that can only read data — `db_datareader`, or any other "read access" role — can connect and gets database size, and nothing else. SQL Server refuses the views the monitor reads with `The user does not have permission to perform this action.` (Msg 297). The message before it names what was refused: Msg 300 `VIEW SERVER STATE` (`VIEW SERVER PERFORMANCE STATE` on 2022) for the server views, including transaction log space and tempdb free space, or Msg 262 `VIEW DATABASE STATE` (`VIEW DATABASE PERFORMANCE STATE` on 2022) for the replication view. The monitor stays online, reports the **Connections**, **Activity**, **Throughput**, **Locks and Blocking**, **Storage** and **Replication** groups as missing a grant, and shows the `GRANT` above next to them. `VIEW SERVER STATE` covers all of them.
>
> Two views do not refuse: without the grant, `sys.dm_exec_sessions` and `sys.dm_exec_requests` quietly show only the monitor's own session. The monitor never reads them on their own — always alongside a view that does refuse — so a missing grant can never be recorded as "1 connection".

### Azure SQL Database

Azure SQL Database has no server-level permissions — `GRANT VIEW SERVER STATE` fails there — so the same views are opened by a database-level grant instead. Create a login in `master`, give it a user in the database you are monitoring, and grant the permission there, not in `master`:

```sql
-- Connected to master, as the server admin:
CREATE LOGIN oneuptime_health WITH PASSWORD = 'a-strong-password';

-- Connected to the monitored database:
CREATE USER oneuptime_health FOR LOGIN oneuptime_health;
GRANT VIEW DATABASE STATE TO oneuptime_health;
```

That is enough on vCore databases and on DTU databases at S2 and above. On **Basic, S0 and S1**, and for any database in an **elastic pool**, Azure lets only the server admin, the Microsoft Entra admin, or members of the `##MS_ServerStateReader##` server role read these views, whatever the database grants say. There, the server admin also adds the login to that role:

```sql
-- Connected to master, as the server admin:
ALTER SERVER ROLE ##MS_ServerStateReader## ADD MEMBER oneuptime_health;
```

`##MS_ServerStateReader##` works on every tier, so it is also the fallback if `VIEW DATABASE STATE` turns out not to be enough. A new role membership can take a few minutes to apply, and only reaches new connections; the probe opens a new connection on every check.

A contained database user (`CREATE USER oneuptime_health WITH PASSWORD = '...'` in the monitored database, with no login) works with `VIEW DATABASE STATE` on S2 and above, but cannot join `##MS_ServerStateReader##`: server roles take logins only. To move a contained user to the role, drop it (`DROP USER oneuptime_health;`) and follow the statements above.

The probe recognises Azure SQL Database by `SERVERPROPERTY('EngineEdition')` rather than by its version — Azure SQL Database reports `12.0.2000.8` whatever it actually runs, which reads as SQL Server 2014. So the monitor's **Engine** reads `Azure SQL Database 12.0.2000.8`, and a missing grant is shown as the Azure statement above, never as `VIEW SERVER STATE`.

- **Replication is not collected on Azure SQL Database.** Azure SQL Database has no `sys.dm_hadr_database_replica_states`, so the **Replication** group is skipped there rather than reported as failing on every check. Azure's own replica views (`sys.dm_database_replica_states`, `sys.dm_geo_replication_link_status`) are not read yet.
- **Connections are per database.** With `VIEW DATABASE STATE`, Azure SQL Database shows only the monitored database's sessions, so **Connections** counts that database rather than the logical server. Monitor each database you care about.
- **TempDB Free Space in an elastic pool is the pool's.** The databases in a pool share one tempdb.

## Create a Database Health monitor

:::steps
### Start a new monitor

Go to **Monitors** and click **Create Monitor**. Under **Monitor Type**, click **More monitor types** and pick **Database Health** under **Database Monitoring**, or type `health` in the search box. Enter a **Name**, then click **Next**.

### Enter the connection details

Pick the **Database Type**, then fill in the host, port, database name and the monitoring user's credentials. Reference the password as a [Monitor Secret](#using-a-monitor-secret-for-the-password) rather than typing it. Every field is described in [Configuration](#configuration).

### Choose what to collect

Every group under **Metric Groups**, in **More fields**, starts on. Leave them on unless you have a reason to turn one off — see [Metric groups](#metric-groups).

### Test the connection

Click **Test Monitor** to run one check before you save, and read what it collected.

### Set the criteria

Review the criteria the monitor starts with and add your own — see [Setting up criteria](#setting-up-criteria). Then click **Next**.

### Pick probes and create

Select the **Probes** that can reach the database and a **Monitoring Interval**, then click **Create Monitor**.
:::

## Configuration

| Field | What to enter |
|---|---|
| **Database Type** | PostgreSQL, MySQL, or Microsoft SQL Server. Choosing a type sets the default port and decides which queries run. |
| **Host** | The database host reachable from the probe (for example `db.internal`). |
| **Port** | The database port. |
| **Database Name** | The database to connect to. Database-scoped metrics (size, cache hit ratio, temp spill) are reported for this database; server-scoped metrics (connections, uptime, replication) are reported for the whole server — except on Azure SQL Database, where connections are counted for the monitored database only. |
| **Authentication** | Microsoft SQL Server only: **Username and password**, the default, or **Windows Integrated Authentication**, which signs in as the probe process. See [Windows Integrated Authentication](/docs/monitor/sql-monitor#windows-integrated-authentication) on the SQL Query Monitor page — the setup is identical. |
| **Username** | The monitoring user. Required unless you use Windows Integrated Authentication. |
| **Password** | The password. Reference a [Monitor Secret](/docs/monitor/monitor-secrets) with `{{monitorSecrets.name}}` rather than typing it in plain text (see [Using a Monitor Secret](#using-a-monitor-secret-for-the-password)). |
| **Use SSL/TLS** | Connect over TLS. When enabled you can turn off **Verify server certificate** for a self-signed certificate. |

### More fields

**Metric Groups** waits here: which groups to run, out of Connections, Activity, Throughput, Locks and Blocking, Storage, Replication and Maintenance. All are on by default; see [Metric groups](#metric-groups). The monitor's details list them as **Collected Metric Groups**.

| Field | Default | Maximum | What it limits |
|---|---|---|---|
| **Connection Timeout (ms)** | `10000` | `30000` | How long to wait to establish a connection. |
| **Statement Timeout (ms)** | `10000` | `60000` | The cap on any single catalog query. |

The statement timeout default is deliberately tighter than the SQL Query Monitor's: these queries return in milliseconds on a healthy server, so if `pg_stat_activity` takes ten seconds the useful signal is "this server is in trouble", not a longer wait. A value above the maximum is lowered to the maximum.

## Using a Monitor Secret for the password

So the password is never stored in plain text on the monitor:

:::steps
1. Go to **Monitors → Settings → Outbound Monitor Secrets** and create a [Monitor Secret](/docs/monitor/monitor-secrets).
2. Name it (for example `dbPassword`) and give this monitor access to it.
3. In the monitor's **Password** field, enter `{{monitorSecrets.dbPassword}}`.
:::

The secret is resolved server-side before the configuration is handed to a probe. The Host, Username, and Database Name fields accept the same reference. Credentials are never written to logs, monitor feeds, or alert templates.

## Metric groups

A group is one unit you switch on or off, and the unit a missing grant is reported against. Groups exist so that one missing grant costs you one group rather than the whole monitor. A group's statements run one at a time, so a group can be partly collected: it then appears in both `collectedGroups` and `unavailableGroups`. SQL Server's **Storage** group for a login without `VIEW SERVER STATE` is the common case — database size is collected, log space and tempdb free space are not.

| Group | What it collects | Needs |
|---|---|---|
| Connections | Connection counts, the configured ceiling, aborted connects, server uptime | PostgreSQL: `pg_monitor`. MySQL: `performance_schema`. SQL Server: `VIEW SERVER STATE` |
| Activity | Longest running query, longest open transaction, open transactions | PostgreSQL: `pg_monitor`. MySQL: `PROCESS`. SQL Server: `VIEW SERVER STATE` |
| Throughput | Transactions, queries, cache hit ratio, disk reads and writes, I/O time | PostgreSQL: none beyond `CONNECT`. MySQL: `performance_schema`. SQL Server: `VIEW SERVER STATE` |
| Locks | Blocked sessions, lock waits, deadlocks, table lock waits | PostgreSQL: `pg_monitor`. MySQL: `performance_schema`. SQL Server: `VIEW SERVER STATE` |
| Storage | Database size, temp spill, log space, tempdb free space | PostgreSQL: none beyond `CONNECT`. MySQL: `SELECT` on the database. SQL Server: none for database size; `VIEW SERVER STATE` for log space and tempdb free space |
| Replication | Connected replicas, replication lag in seconds and bytes, inactive slots, recovery state | PostgreSQL: `pg_monitor`. MySQL: `REPLICATION CLIENT`. SQL Server: `VIEW SERVER STATE`; not collected on Azure SQL Database |
| Maintenance | Transaction ID wraparound headroom, dead tuples, tables never autovacuumed, checkpoints | PostgreSQL: `pg_monitor` |

On Azure SQL Database, read `VIEW DATABASE STATE` wherever this table says `VIEW SERVER STATE` — or `##MS_ServerStateReader##` on Basic, S0, S1 and elastic pools. See [Azure SQL Database](#azure-sql-database).

Turning a group off is silent: no metrics, no collection issue, no alert. It is the right move in two cases:

- **You cannot get the grant.** Turning the group off stops the collection issue from recurring on every check.
- **The queries are too expensive.** On MySQL, **Storage** is the usual candidate: database size comes from summing `information_schema.TABLES`, which on a schema with tens of thousands of tables is not free and runs on every check. Turn it off, or move that monitor to a five-minute interval.

Clearing every group is not a way to collect nothing — an empty list is normalized back to all groups, so a monitor can never be saved in a state where it silently collects nothing.

## What happens when a metric cannot be collected

**A missing grant never takes the monitor offline.** This is the single most important behaviour of this monitor type, and it is worth stating precisely.

| What fails | Monitor status | What you see |
|---|---|---|
| **The connection**, or the probe query — bad credentials, refused connection, TLS failure, connect timeout | **Offline** | `Database Is Online` is false, and whatever incident and on-call policy you attached to it fires. |
| **A group** — a missing grant, a disabled `performance_schema`, a statement timeout | **Stays online** | The metrics that group could not read are **absent**, not zero. No chart line is drawn, no threshold on those series can match, and no incident can be raised from them. The check records one collection issue naming the group, the reason, and — where there is one — the exact `GRANT` to run, which is shown on the monitor's summary and counted in **Metric Groups Failed**. |
| **The engine cannot produce a metric at all** — stock MySQL has no deadlock counter; SQL Server leaves its connection ceiling unlimited by default so a "used percent" would be meaningless | **Stays online** | The metric is simply absent. This is **not** a collection issue, does not count toward **Metric Groups Failed**, and is not something to fix. See the Engines column in [Metrics collected](#metrics-collected). |

Absent always means absent. A value that was not measured is never reported as `0`, because a chart of fabricated zeroes is worse than a gap — you can see a gap.

> [!TIP]
> To alert on lost visibility, use `Database Collection Error`, or a threshold on **Metric Groups Failed**. Make both of them alerts rather than incidents: a revoked grant is a ticket, not a page.

### "The user does not have permission to perform this action"

This is SQL Server's message (Msg 297) for a login that can connect but cannot read the server's state views. It always means a missing grant, never a fault in the database. SQL Server sends it second, after a message that names the permission it refused, and the monitor shows both: for example `VIEW SERVER STATE permission was denied on object 'server', database 'master'. The user does not have permission to perform this action.` Next to it is the statement that fixes it for the platform the probe connected to:

- **SQL Server or Azure SQL Managed Instance** — `GRANT VIEW SERVER STATE TO oneuptime_health;`, run in `master` (the monitor shows it as `GRANT VIEW SERVER STATE TO [<monitoring_login>]; -- run in master`).
- **Azure SQL Database** — `GRANT VIEW DATABASE STATE TO oneuptime_health;`, run in the monitored database; on Basic, S0, S1 and elastic pools, `##MS_ServerStateReader##` membership instead. See [Azure SQL Database](#azure-sql-database).

Database size keeps being collected in the meantime, because it is the one **Storage** metric any login can read.

## Metrics collected

Forty-one series across eight categories. Engines lists the engines that can actually produce the series; on any other engine it is simply absent. Group is the collection group the series belongs to, which is what you toggle and what degrades together.

### Availability

| Metric | Series | Group | Engines |
|---|---|---|---|
| **Uptime** (s) | `oneuptime.monitor.database.uptime.seconds` | Connections | PostgreSQL, MySQL, SQL Server |
| **Metric Groups Failed** | `oneuptime.monitor.database.metric.groups.failed` | Connections | PostgreSQL, MySQL, SQL Server |

### Connections

| Metric | Series | Group | Engines |
|---|---|---|---|
| **Connections** | `oneuptime.monitor.database.connections.total` | Connections | PostgreSQL, MySQL, SQL Server |
| **Active Connections** | `oneuptime.monitor.database.connections.active` | Connections | PostgreSQL, MySQL, SQL Server |
| **Maximum Connections** | `oneuptime.monitor.database.connections.max` | Connections | PostgreSQL, MySQL |
| **Connections Used** (%) | `oneuptime.monitor.database.connections.used.percent` | Connections | PostgreSQL, MySQL |
| **Idle In Transaction** | `oneuptime.monitor.database.connections.idle.in.transaction` | Connections | PostgreSQL |
| **Aborted Connects** | `oneuptime.monitor.database.connections.aborted.total` | Connections | MySQL |

### Throughput

| Metric | Series | Group | Engines |
|---|---|---|---|
| **Transactions** | `oneuptime.monitor.database.transactions.total` | Throughput | PostgreSQL, SQL Server |
| **Queries** | `oneuptime.monitor.database.queries.total` | Throughput | MySQL, SQL Server |
| **Slow Queries** | `oneuptime.monitor.database.queries.slow.total` | Throughput | MySQL |
| **Rollback Ratio** (%) | `oneuptime.monitor.database.rollback.percent` | Throughput | PostgreSQL |
| **Longest Running Query** (s) | `oneuptime.monitor.database.query.longest.seconds` | Activity | PostgreSQL, MySQL, SQL Server |
| **Longest Open Transaction** (s) | `oneuptime.monitor.database.transaction.longest.seconds` | Activity | PostgreSQL, MySQL, SQL Server |
| **Open Transactions** | `oneuptime.monitor.database.transaction.open.count` | Activity | MySQL |

### Locks and Blocking

| Metric | Series | Group | Engines |
|---|---|---|---|
| **Blocked Sessions** | `oneuptime.monitor.database.sessions.blocked` | Locks | PostgreSQL, MySQL, SQL Server |
| **Lock Waits** | `oneuptime.monitor.database.locks.waiting` | Locks | PostgreSQL, MySQL, SQL Server |
| **Deadlocks** | `oneuptime.monitor.database.deadlocks.total` | Locks | PostgreSQL, SQL Server |
| **Table Lock Waits** | `oneuptime.monitor.database.table.locks.waited.total` | Locks | MySQL |

Stock MySQL exposes no deadlock counter of any kind, which is why **Deadlocks** is PostgreSQL and SQL Server only.

### Cache and I/O

| Metric | Series | Group | Engines |
|---|---|---|---|
| **Cache Hit Ratio** (%) | `oneuptime.monitor.database.cache.hit.percent` | Throughput | PostgreSQL, MySQL, SQL Server |
| **Disk Reads** | `oneuptime.monitor.database.disk.reads.total` | Throughput | PostgreSQL, MySQL, SQL Server |
| **Disk Writes** | `oneuptime.monitor.database.disk.writes.total` | Throughput | MySQL, SQL Server |
| **I/O Read Time** (ms) | `oneuptime.monitor.database.io.read.time.ms` | Throughput | PostgreSQL, SQL Server |
| **I/O Write Time** (ms) | `oneuptime.monitor.database.io.write.time.ms` | Throughput | PostgreSQL, SQL Server |
| **Page Life Expectancy** (s) | `oneuptime.monitor.database.page.life.expectancy.seconds` | Throughput | SQL Server |
| **Memory Grants Pending** | `oneuptime.monitor.database.memory.grants.pending` | Throughput | SQL Server |

PostgreSQL only measures I/O read and write time when `track_io_timing` is on. It is off by default, and then PostgreSQL reports both as `0` — so on PostgreSQL a flat zero in those two series usually means "not measured", not "fast". That is a server setting, not a permissions problem.

### Storage

| Metric | Series | Group | Engines |
|---|---|---|---|
| **Database Size** (bytes) | `oneuptime.monitor.database.size.bytes` | Storage | PostgreSQL, MySQL, SQL Server |
| **Temp Bytes Written** (bytes) | `oneuptime.monitor.database.temp.bytes.total` | Storage | PostgreSQL |
| **Temp Disk Tables** | `oneuptime.monitor.database.temp.disk.tables.total` | Storage | MySQL |
| **Log Space Used** (%) | `oneuptime.monitor.database.log.space.used.percent` | Storage | SQL Server |
| **TempDB Free Space** (bytes) | `oneuptime.monitor.database.tempdb.free.bytes` | Storage | SQL Server |

### Replication

| Metric | Series | Group | Engines |
|---|---|---|---|
| **Connected Replicas** | `oneuptime.monitor.database.replica.count` | Replication | PostgreSQL, SQL Server |
| **Replication Lag** (s) | `oneuptime.monitor.database.replication.lag.seconds` | Replication | PostgreSQL, MySQL |
| **Replication Lag (Bytes)** (bytes) | `oneuptime.monitor.database.replication.lag.bytes` | Replication | PostgreSQL, SQL Server |
| **Is In Recovery** | `oneuptime.monitor.database.is.in.recovery` | Replication | PostgreSQL |
| **Inactive Replication Slots** | `oneuptime.monitor.database.replication.slots.inactive` | Replication | PostgreSQL |

Replication metrics are reported from whichever side of the link the monitor is connected to. Point a monitor at the primary to see connected replicas and the send queue; point one at each standby to see how far behind that standby actually is.

Lag in seconds reads as zero on an idle primary even when a replica is far behind, because nothing new has been written. **Replication Lag (Bytes)** does not have that blind spot, so alert on both.

### Maintenance

| Metric | Series | Group | Engines |
|---|---|---|---|
| **Transaction ID Used** (%) | `oneuptime.monitor.database.transaction.id.used.percent` | Maintenance | PostgreSQL |
| **Dead Tuples** | `oneuptime.monitor.database.dead.tuples` | Maintenance | PostgreSQL |
| **Tables Never Autovacuumed** | `oneuptime.monitor.database.tables.never.autovacuumed` | Maintenance | PostgreSQL |
| **Requested Checkpoints** | `oneuptime.monitor.database.checkpoints.requested.total` | Maintenance | PostgreSQL |
| **Timed Checkpoints** | `oneuptime.monitor.database.checkpoints.timed.total` | Maintenance | PostgreSQL |

> [!IMPORTANT]
> **Transaction ID Used** deserves a criterion on every PostgreSQL monitor you create. PostgreSQL refuses all writes when it reaches 100%, recovery means a single-user-mode vacuum with the database down, and almost nobody watches it. Alert well below the cliff — 80% leaves days of headroom on most workloads.

Counters ending in `total` are cumulative since the server started. Compare two points in time to get a rate; a single value is only meaningful against its own history, and it resets to zero when the server restarts (which **Uptime** will show you).

**Cache Hit Ratio** and **Rollback Ratio** are worked out on every check from what their counters moved since the monitor's previous check, not since the server started, so a cache that starts missing shows at once. The first check after the probe starts, and the first after the server restarts, carry neither.

## Setting up criteria

| Filter type | What it checks |
|---|---|
| **Database Is Online** | Whether the database was reachable and the probe query succeeded. This is the offline criterion the monitor is created with, and it is the only check that reflects reachability. |
| **Database Metric** | Pick a metric, then compare it: Greater Than, Less Than, Greater Than Or Equal To, Less Than Or Equal To, Equal To or Not Equal To. The metric picker offers only the metrics your selected engine can produce, so you cannot build a criterion that would sit permanently unmet (one exception: the **Replication** metrics offered for Microsoft SQL Server are never collected on Azure SQL Database). If the metric was not collected on a check — the group failed, or the engine does not report it — the filter does not match, and does not match "false" either: it is skipped. A permissions problem cannot page anyone. |
| **Database Collection Error** | The collection issue summary for the check, one "group: message" per unavailable group. Alert when it is not empty to catch lost visibility, or use Contains to watch for one specific group. |
| **JavaScript Expression** | Full control. See [JavaScript Expressions](/docs/monitor/javascript-expression). |

Thresholds are whole numbers. Write `90`, not `90.5` — percentages and seconds are compared as integers.

**Database Is Online** and **Database Metric** can be checked over time: tick **Evaluate this criteria over a period of time**, then pick how to **Evaluate** the values (for example **All Values**) and **For the last**. Over time, the filter's **If No Data** setting decides what a missing value means; keep it on **Ignore** so a missing grant still cannot page anyone.

### JavaScript expression variables

For a Database Health monitor the expression has access to:

| Variable | Type | Description |
|---|---|---|
| `isOnline` | boolean | Whether the connection and the probe query both succeeded |
| `engineVersion` | string | The version string the server reported (on SQL Server, the bare `ProductVersion`; the monitor summary names the platform beside it) |
| `connectionError` | string | Sanitized connection error, empty when there was none |
| `collectedGroups` | array | The groups that produced values on this check |
| `unavailableGroups` | array | The groups with a statement that could not be collected, each with a reason and a remediation. A partly collected group is in both lists |
| `metrics` | object | Collected values keyed by series name; a series that was not collected is absent |

```javascript
{{isOnline}} === true && {{collectedGroups}}.length >= 5
```

To read one metric in an expression, put its dotted series name inside the braces, or index the whole `metrics` object — either works:

```javascript
{{metrics}}['oneuptime.monitor.database.connections.used.percent'] > 90
```

For a threshold on a single metric, reach for **Database Metric** rather than an expression: it resolves the series for you, only offers what your engine can produce, and skips the check when the value was not collected instead of comparing against nothing.

### Example: a PostgreSQL primary

| Order | Criteria | Filter |
|---|---|---|
| 1 | **Offline** | `Database Is Online` is `false`. |
| 2 | **Degraded** | `Database Metric` → **Connections Used** is greater than `90`, evaluated over 5 minutes with All Values so a single spike does not page. |
| 3 | **Degraded** | `Database Metric` → **Transaction ID Used** is greater than `80`. |
| 4 | **Degraded** | `Database Metric` → **Blocked Sessions** is greater than `0`, over 5 minutes. |
| 5 | **Online** | `Database Is Online` is `true`. |

Criteria are evaluated top to bottom and the first match wins, so list the alerting criteria first and the healthy one last.

Attach an on-call policy to the offline criterion, and leave anything derived from **Metric Groups Failed** or `Database Collection Error` as an alert with no on-call policy attached.

## Things to consider

- **The queries run on every check.** They are cheap by design, but "cheap" is relative to the interval. A one-minute interval against a server with thousands of sessions is more `pg_stat_activity` scanning than you may want; five minutes is plenty for capacity metrics.
- **Point the monitor at the database you care about.** Size, cache hit ratio, and temp spill are per-database. Connections, uptime, and replication are per-server and will read the same from any database on that instance.
- **One monitor per instance, not per database**, unless you specifically want per-database size and cache metrics — otherwise you multiply the server-scoped queries for no new information. Azure SQL Database is the exception: it reports connections per database, so monitor each database there.
- **Alert on rates, not on counters.** Anything ending in `total` only climbs, so a "greater than" threshold on it fires once and never recovers. Chart it, or compare it across a window.
- **Prefer a Monitor Secret over a plain-text password.** The credential then stays encrypted at rest and never appears on the monitor.
- **The monitor never writes.** Every query is a read against a statistics view — on PostgreSQL inside a read-only transaction, on MySQL in a read-only session. Anything it cannot read is reported as a missing metric, never as an outage.

## Troubleshooting

:::details The monitor is offline, but the database is up
Offline means the probe could not connect, or the probe query failed: the host or port is not reachable from the probe, the login was refused, TLS failed, or the connection timed out. The monitor's summary shows the error. Check that the probe can reach the database (a OneUptime-hosted probe needs a public address; otherwise use a [custom probe](/docs/probe/custom-probe)), check the username and the password or its monitor secret, and turn off **Verify server certificate** for a self-signed certificate. Then click **Test Monitor** to check again.
:::

:::details **Connections**, **Activity** and **Locks and Blocking** are missing on PostgreSQL
The login is not a member of `pg_monitor` or `pg_read_all_stats`, and is not a superuser, so the probe skips those groups instead of recording wrong numbers. Run `GRANT pg_monitor TO oneuptime_health;` as described in [PostgreSQL](#postgresql).
:::

:::details **Connections**, **Throughput** and **Locks and Blocking** are missing on MySQL
Either the login lacks `SELECT` on `performance_schema`, or `performance_schema` is off on the server; the monitor's summary shows MySQL's message. For a missing grant, run the statements in [MySQL](#mysql). A disabled `performance_schema` needs `performance_schema = ON` in the server's configuration and a restart.
:::

:::details **I/O Read Time** and **I/O Write Time** are always 0 on PostgreSQL
PostgreSQL measures them only when `track_io_timing` is on, and it is off by default. Turn it on in the server's configuration, or in your managed service's parameter group, to see real values. It is not a missing grant.
:::

:::details **Metric Groups Failed** is above 0 on every check
A group cannot be collected on any check, so the same collection issue repeats. The monitor's summary names the group, the reason and the `GRANT` that fixes it. Run the grant, or, if you cannot get it, turn that group off under **More fields → Metric Groups** so the issue stops recurring.
:::

## Next steps

:::cards
- [SQL Query Monitor](/docs/monitor/sql-monitor): Alert on your own query's result, next to the server's health.
- [Databases](/docs/telemetry/databases): See each database's metrics, logs and callers on one page.
- [Monitor Secrets](/docs/monitor/monitor-secrets): Keep the monitoring user's password encrypted.
- [Custom Probe](/docs/probe/custom-probe): Reach a database inside your network.
:::
