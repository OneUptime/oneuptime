# OneUptime Health

OneUptime checks itself every 5 minutes: its databases, its background jobs, its probes, its address and its settings. What needs attention is listed at the top of **OneUptime Health** in the Admin Dashboard, worst first. On the server, `npm run doctor` on Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` on the standalone quickstart, and `helm test` and `diagnose.sh` on Kubernetes, print the same findings. Each finding links to its section on this page, or to the guide that covers it in full.

:::cards
- [Before you start](#before-you-start): Where the findings are listed, and the commands this page uses.
- [Datastores that do not answer](#datastores-that-do-not-answer): PostgreSQL, ClickHouse and Valkey.
- [PostgreSQL health](#postgresql-health): Connections, OneUptime's pool, lock waits, long transactions, table bloat, transaction ID age, the disk and replication slots, the read replica, a pooler and PostgreSQL's TLS certificate.
- [Valkey health](#valkey-health): Its eviction policy, memory, connections and saving to disk.
- [ClickHouse health](#clickhouse-health): Refused inserts, mutations, parts, its disk and its schema.
- [Telemetry and clocks](#telemetry-and-clocks): Refused telemetry, and clocks that disagree.
- [Probes](#probes): Batching, pings, the synthetic browser and replicas.
- [Address and certificates](#address-and-certificates): Visitor addresses, live updates, the proxy in front of OneUptime, TLS and your own certificate authority.
- [Settings, license and messaging](#settings-license-and-messaging): Environment variables, startup migrations, master admins' two-factor authentication, the Enterprise license, messaging and custom channels, and Slack and Microsoft Teams.
- [Seen from the host and the cluster](#seen-from-the-host-and-the-cluster): What the scheduled doctor found on the server or in the cluster, and when its reports stop.
- [Checks that could not run](#checks-that-could-not-run): When OneUptime could not read what it checks.
- [Findings with a guide of their own](#findings-with-a-guide-of-their-own): Migrations and upgrades, background and scheduled jobs, processes and releases, ClickHouse's refused inserts and retention, the secrets, the heartbeat, the network, Twilio's callbacks and updates.
:::

## Before you start

Commands for Docker Compose run on the server, in the folder OneUptime was installed in. Commands for Kubernetes use the release name `my-oneuptime`, as in [Kubernetes and Helm](/docs/installation/kubernetes): put yours in its place, and add `-n <namespace>` to each when OneUptime does not run in kubectl's current namespace. They reach the PostgreSQL, ClickHouse and Valkey that come with OneUptime. If you run your own, run the same queries with your own client.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab Standalone quickstart
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Run them beside `compose.quickstart.yml`. The doctor runs on OneUptime's own image, so it needs neither the repository nor Node.js: see [Standalone quickstart](/docs/installation/docker-compose#standalone-quickstart-no-clone-no-nodejs).
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` prints the same, and checks the pods, the volumes and the ingress too: see [Troubleshooting](/docs/installation/kubernetes#troubleshooting).
:::

## Datastores that do not answer

### PostgreSQL does not answer

PostgreSQL holds projects, monitors, incidents, status pages and users. While it does not answer, OneUptime cannot read or save anything. The usual causes, most likely first: its container or pod stopped or keeps restarting, its disk is full, the password OneUptime connects with is not PostgreSQL's, it ran out of memory, or every connection is taken.

When the finding says PostgreSQL's disk is full, see [PostgreSQL disk](#postgresql-disk). When it says OneUptime's pool is full while PostgreSQL answers, PostgreSQL runs: see [PostgreSQL connection pool](#postgresql-connection-pool).

:::tabs
@tab Docker Compose
See whether it runs, and read why it stopped:

```bash
npm run ps
npm run logs -- postgres
df -h
```

A full disk: free space on the server, then run `npm start`. `password authentication failed` in the log: set `DATABASE_PASSWORD` in `config.env` back to the password PostgreSQL was created with, then run `npm start`. Otherwise run `npm start` to start it again.
@tab Kubernetes
See whether it runs, and read why it stopped:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` in `kubectl describe`: raise `postgresql.primary.resources.limits.memory` in your Helm values. A full disk: raise `postgresql.primary.persistence.size`. Then run `helm upgrade`. With your own PostgreSQL (`externalPostgres`), check that it runs and that this cluster can reach it.
:::

### ClickHouse does not answer

ClickHouse holds logs, metrics, traces and monitor results. While it does not answer, none of them is saved. Monitors of logs, metrics and traces wait for it. All other monitors, incidents and on-call paging go on. OneUptime also starts without it, and uses it as soon as it answers. The usual causes: its container or pod stopped, its disk is full, or it ran out of memory.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

A full disk: free space on the server, and turn on automatic pruning on the **ClickHouse** page of OneUptime Health, then run `npm start`.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` in `kubectl describe`: raise `clickhouse.resources.limits.memory`. A full disk: raise `clickhouse.persistence.size`. Then run `helm upgrade`.
:::

### Valkey does not answer

Valkey holds OneUptime's cache, its rate limit counters and its locks, and carries the live updates. While it does not answer, live updates stop, and nobody can sign in, as the attempts cannot be counted. Monitors, on-call paging and the other background jobs go on. OneUptime also starts without it, and uses it as soon as it answers. The usual causes: its container or pod stopped, it ran out of memory, or the password OneUptime connects with is not Valkey's.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

The last command answers `PONG` when Valkey works. Run `npm start` to start it again. With your own Valkey, check that `VALKEY_HOST` in `config.env` names it, and that the server can reach it.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` in `kubectl describe pod`: raise `valkey.master.resources.limits.memory`, then run `helm upgrade`.
:::

## PostgreSQL health

### PostgreSQL connections

PostgreSQL is close to `max_connections`. Once every connection is taken, it refuses new ones, and requests and background jobs fail.

OneUptime Health counts every connection against what OneUptime's role can open, and judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 80% it is worth a look: Capacity says it is near its limit and emails the master admins. From 90% it is something to fix: the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once the count is back under 80%.

:::tabs
@tab Docker Compose
See who holds the connections:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Run PgBouncer: start the `pgbouncer` profile of `docker-compose.scale.yml`, with `DATABASE_HOST=pgbouncer` and `DATABASE_PORT=6432` in `config.env`. Or raise `POSTGRES_MAX_CONNECTIONS` in `config.env`. Then run `npm start`.
@tab Kubernetes
See who holds the connections:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Set `pgbouncer.enabled: true` in your Helm values. Or raise PostgreSQL's `max_connections` and lower `deployment.databaseMaxOpenConnections`, the connections each pod opens. Then run `helm upgrade`.
:::

### PostgreSQL connection pool

Each OneUptime process opens at most a set number of connections to PostgreSQL, its pool: 50 by default. The pool was full as the check began and as it ended, and queries waited for a connection. A query that waits too long fails. Slow or blocked queries that hold their connections are the usual cause: **PostgreSQL lock waits** and **PostgreSQL long transactions** name the sessions in their way, so fix those first. When the queries of a process wait until they fail, its **PostgreSQL** finding says the pool is full while PostgreSQL answers, and this fix holds for it too.

:::tabs
@tab Docker Compose
See which containers hold connections, in what state, and the queries that have run longest:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

If OneUptime needs more connections, set `DATABASE_MAX_OPEN_CONNECTIONS` in `config.env` higher than 50, its default, keeping every container's pool within PostgreSQL's `max_connections` (`POSTGRES_MAX_CONNECTIONS`). Then run `npm start`.
@tab Kubernetes
See which pods hold connections, in what state, and the queries that have run longest:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

If OneUptime needs more connections, raise `deployment.databaseMaxOpenConnections` in your Helm values, or a component's own `databaseMaxOpenConnections`, keeping every pod's pool within PostgreSQL's `max_connections`. Then run `helm upgrade`.
:::

### PostgreSQL lock waits

Queries are waiting for locks other queries hold. Requests and background jobs that need the same rows wait with them. The usual cause is one long transaction, or a query left running by a process that stopped.

The **PostgreSQL** page of OneUptime Health lists them under **Lock waits**, on every edition: each query that waits, the query that holds its lock, and the statements that end that one. Run them with `psql`, as below: the first cancels the query, and the second ends its connection, which ends a transaction left open too.

:::tabs
@tab Docker Compose
List each waiting query, the query that blocks it, and how long it has waited:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

End the blocking query with its `blocking_pid`, gently first:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
List each waiting query, the query that blocks it, and how long it has waited:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

End the blocking query with its `blocking_pid`, gently first:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL long transactions

A transaction has been open for more than an hour, so vacuum cannot remove the rows it may still see: tables and their indexes grow, and queries slow down. OneUptime's own sessions cannot hold one open that long. Another client of its database can: a `psql` left open after `BEGIN`, a long `pg_dump`, a reporting tool, a prepared transaction nobody committed, or a replication slot whose standby or consumer fell behind. The finding names which: the session, with its process ID; the prepared transaction, with its gid; or the replication slot. Past 6 hours, or once it holds vacuum back by more than 100 million transaction IDs, it is something to fix. Let a backup or a restore finish unless it is stuck, and never end a session that runs a OneUptime migration: one ended halfway starts over on the next start.

:::tabs
@tab Docker Compose
List the transactions open longest, and the prepared transactions:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

End the session the finding names with its process ID, which rolls back its transaction. Commit or roll back a prepared transaction with its gid, as the application that prepared it would:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Drop a replication slot whose standby or consumer is gone as [PostgreSQL replication slot](#postgresql-replication-slot) shows.
@tab Kubernetes
List the transactions open longest, and the prepared transactions:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

End the session the finding names with its process ID, which rolls back its transaction. Commit or roll back a prepared transaction with its gid, as the application that prepared it would:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Drop a replication slot whose standby or consumer is gone as [PostgreSQL replication slot](#postgresql-replication-slot) shows.
:::

### PostgreSQL table bloat

A table holds more than a million dead rows, over a fifth of its live rows, and vacuum has not cleaned it for a day. Dead rows are what updates and deletes leave behind until vacuum removes them: until then, the table and its indexes grow, and the queries that read it slow down. When something holds vacuum back, the finding names it: end that first, as [PostgreSQL long transactions](#postgresql-long-transactions) shows, since vacuum cannot remove a row that is still held.

:::tabs
@tab Docker Compose
See the tables with the most dead rows, when each was last vacuumed, and whether autovacuum is on:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Vacuum the table the finding names:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

If it happens again, check that autovacuum is on, for PostgreSQL and for that table.
@tab Kubernetes
See the tables with the most dead rows, when each was last vacuumed, and whether autovacuum is on:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Vacuum the table the finding names:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

If it happens again, check that autovacuum is on, for PostgreSQL and for that table.
:::

### PostgreSQL transaction ID age

PostgreSQL numbers transactions, and must freeze old rows before the numbers run out. When autovacuum cannot keep up, the oldest transaction ID grows towards the limit, where PostgreSQL stops taking writes to protect the data. The usual causes: autovacuum is off or too slow, or a transaction that has stayed open for a long time keeps it from freezing rows.

:::tabs
@tab Docker Compose
See the age of each database, the oldest tables, and transactions that stay open:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

End a transaction that has been open for hours with `pg_terminate_backend(<pid>)`, and freeze the oldest tables:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
See the age of each database, the oldest tables, and transactions that stay open:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

End a transaction that has been open for hours with `pg_terminate_backend(<pid>)`, and freeze the oldest tables:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL disk

PostgreSQL's volume is filling up, or PostgreSQL refused a write because its disk is full. Every incident, alert, monitor status change and on-call event is saved in PostgreSQL. Once its disk is full, it refuses every write, and it stops once it cannot write its WAL: OneUptime stops with it. OneUptime counts every database and the WAL against the size of the volume: worth a look from 80% used, something to fix from 90%. **Health > Capacity** emails the master admins too. A refused write is reported for 10 minutes after the last one, on any install. When a replication slot that nothing uses keeps WAL on the volume, the finding names it: see [PostgreSQL replication slot](#postgresql-replication-slot).

:::tabs
@tab Docker Compose
The bundled PostgreSQL keeps its data in the `postgres` volume, on the server's own disk, which the **ClickHouse disk** finding already watches. See how full the disk is, and what takes the room:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Free space on the server's disk, or grow it. When PostgreSQL has a disk of its own, set `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` to its size (`500G`, `500Gi`, or bytes) and run `npm start`, so OneUptime can say how full it is. Set it again when you grow the disk.
@tab Kubernetes
The chart tells OneUptime the size of PostgreSQL's volume: `postgresql.primary.persistence.size` (25Gi by default), or `postgresOperator.cnpg.persistence.size` with CloudNativePG. For a PostgreSQL of your own, set `externalPostgres.volumeSize` to the size of its disk. See how full the volume is, and whether its StorageClass can grow it:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Raise the size in your Helm values and run `helm upgrade`: the volume grows in place when its StorageClass allows volume expansion. Grow your own PostgreSQL's disk where it runs, then set `externalPostgres.volumeSize` to its new size.

Storage such as `local-path`, which k3s uses, `hostPath` or NFS does not hold a volume to its size: `df` above then shows the disk under it, with more room than the finding counts. Tell OneUptime the size of that disk with `extraEnv` in your Helm values, run `helm upgrade`, and set it again when you grow the disk:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

When ClickHouse keeps its data on that disk too, the **ClickHouse disk** finding watches the disk as a whole.
:::

### PostgreSQL replication slot

A replication slot keeps every WAL segment its standby or consumer has not received yet. When nothing uses the slot any more, such as a standby that was removed or a backup or change-data-capture tool that stopped, it keeps them for good, and PostgreSQL's disk fills. The finding names a slot nothing uses that keeps more than 1 GB of WAL, and calls it something to fix past 10 GB or a fifth of the volume. Drop it only when nothing needs it any more. If a standby or a tool still needs it, bring that back so it catches up.

:::tabs
@tab Docker Compose
List the slots, whether something uses each, and the WAL each keeps:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Drop the slot the finding names:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
List the slots, whether something uses each, and the WAL each keeps:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Drop the slot the finding names:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

With your own PostgreSQL, run the same statements with your own client.
:::

### PostgreSQL read replica

OneUptime sends read-only queries to a read replica, and the replica does not answer, so they go to the primary instead. Nothing is lost, but the primary does all the work.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` and `DATABASE_READ_REPLICA_PORT` in `config.env` name the replica. See what they are, and why the app could not reach it:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

Start the replica, or fix its address, then run `npm start`. To stop using it, empty `DATABASE_READ_REPLICA_HOST` and run `npm start`.
@tab Kubernetes
With CloudNativePG, the chart points OneUptime at its read-only Service when `postgresOperator.cnpg.instances` is more than 1. With your own PostgreSQL, `externalPostgres.readReplica.host` and `externalPostgres.readReplica.port` name the replica. See whether the replicas run:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Start the replica, or fix its address, then run `helm upgrade`. To stop using it, set `postgresOperator.cnpg.readReplica.enabled: false`, or empty `externalPostgres.readReplica.host`.
:::

### PostgreSQL session settings

With `DATABASE_LOCK_TIMEOUT_MS` and `DATABASE_DISABLE_JIT` set, OneUptime asks PostgreSQL for `lock_timeout` and `jit=off` when it connects. A connection pooler in front of PostgreSQL, such as your own PgBouncer, dropped them, so a query can wait for a lock without end.

:::tabs
@tab Docker Compose
Connect through your pooler with your own client and run `SHOW lock_timeout; SHOW jit;` to see what a session gets. Set them on the database, so every session has them whatever the pooler drops:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Or add `options` to `ignore_startup_parameters` in your PgBouncer's configuration.
@tab Kubernetes
The chart's own PgBouncer already passes them on (`pgbouncer.ignoreStartupParameters`), and its PostgreSQL ships `lock_timeout`. With your own pooler or PostgreSQL, set them on the database:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

For an external PostgreSQL, run the same statements with your own client.
:::

### PostgreSQL TLS certificate

OneUptime connects to PostgreSQL over TLS without checking PostgreSQL's certificate. The connection is encrypted, but whoever can get between them can pose as the database and read what OneUptime sends it. Once it checks the certificate, OneUptime connects only when the CA you give, or with none a public CA, signed it for the host it connects to.

:::tabs
@tab Docker Compose
See what `config.env` asks for:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Set `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, put the CA that signed PostgreSQL's certificate in `DATABASE_SSL_CA` unless a public CA did, and run `npm start`. When the certificate does not pass, OneUptime does not connect, and the app's log says why:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
See what the app gets from your values:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Set `externalPostgres.ssl.verify: true`, with the CA that signed PostgreSQL's certificate in `externalPostgres.ssl.ca` unless a public CA did, and run `helm upgrade`. When the certificate does not pass, OneUptime does not connect, and the app and the migrate Job log why:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Valkey health

### Valkey eviction policy

Valkey drops keys to make room when its `maxmemory-policy` is not `noeviction`. OneUptime's locks and counts live in Valkey, so it can drop a lock or a count without a word.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

OneUptime's own Valkey starts with `noeviction`. With your own, set `maxmemory-policy noeviction` in its configuration.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

The chart's Valkey starts with `noeviction`: keep it if you set `valkey.commonConfiguration`. With your own Valkey or a managed one, set `maxmemory-policy noeviction` there.
:::

### Valkey memory

Valkey is close to its `maxmemory`, or has none. Once full it refuses writes: nobody can sign in, and telemetry is refused.

OneUptime Health judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 70% of `maxmemory` it is worth a look: Capacity says it is near its limit and emails the master admins. From 85% it is something to fix: OneUptime refuses telemetry there (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, which is something to fix from its own line when you set it lower), the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once Valkey is back under 70%. A Valkey with no `maxmemory` is worth a look too: it grows until its server runs out of memory, and is then killed.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Raise `VALKEY_MAX_MEMORY` in `config.env` (`2gb` when empty), then run `npm start`. OneUptime keeps no telemetry and no background jobs there, so find what fills it, such as another program that uses the same Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Raise `valkey.master.resources.limits.memory` (Valkey's `maxmemory` is a share of it), or set `valkey.maxmemory`. Then run `helm upgrade`.
:::

### Valkey key evictions

Valkey has dropped keys to make room, and with them rate limit counters, locks or cached data. It happens when the eviction policy is not `noeviction` and memory is full. Fix both, as in [Valkey eviction policy](#valkey-eviction-policy) and [Valkey memory](#valkey-memory).

Valkey counts the keys it evicted from the moment it started. OneUptime Health tells you how many it evicted in the last 30 minutes, with the count since it started: it keeps a reading of Valkey's counters in Valkey every few minutes, and compares them. Half an hour after the last eviction the finding goes away, and so does the outage notification, with no restart of Valkey. Without an earlier reading, a count on a Valkey that started less than an hour ago counts as recent; one on a Valkey that has run longer is not said, as OneUptime cannot tell when it happened.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep evicted_keys
```
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep evicted_keys
```
:::

### Valkey rejected connections

Valkey refused connections because it reached `maxclients`. Each app and worker connection counts.

As with evicted keys, OneUptime Health tells you how many it refused in the last 30 minutes, and the finding goes away half an hour after the last one. From 100 in that time it is something to fix.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Run fewer `app` and `worker` containers, or raise `maxclients` in your own Valkey's configuration.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Lower the most replicas the app, worker and telemetry writer scale to, or raise `maxclients` with `valkey.commonConfiguration`, then run `helm upgrade`.
:::

### Valkey persistence

Valkey could not write to its disk. Until it can, it may refuse every write with a `MISCONF` error. The usual causes: a full disk, a volume it cannot write to, or a host that does not let it fork.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

Free space on the server. If the log says the fork failed, set `vm.overcommit_memory = 1` on the host with `sysctl`. Then run `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

A full volume: raise `valkey.master.persistence.size`, then run `helm upgrade`.
:::

### Valkey restarted

Valkey restarted in the last day: its container or pod was restarted, killed for its memory or moved to another node, or its server rebooted. By default Valkey keeps nothing on disk, so it comes back empty. No queued job is lost, as OneUptime's queues are in PostgreSQL. The caches, rate limit counters and locks Valkey held, OneUptime makes again as it goes, so the fix is to find why it restarted.

Valkey can keep what it holds across a restart, at a cost: it writes every change to disk, in an append-only file synced every second, which takes disk space and adds a little latency on a slow disk. On Kubernetes its memory limit is also set lower, to leave room for rewriting the file.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

To keep what Valkey holds across a restart, set `VALKEY_APPEND_ONLY=yes` in `config.env`, then run `npm start`. Valkey restarts once to turn it on, and that restart does not keep what it held.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

To keep what Valkey holds across a restart, set `valkey.master.persistence.enabled: true`, on a fast disk, then run `helm upgrade`. Kubernetes does not let an upgrade add a volume to the Valkey StatefulSet, so before that delete the StatefulSet and leave its pod running: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## ClickHouse health

### ClickHouse insert backpressure

ClickHouse is refusing inserts, so OneUptime holds telemetry back and its workers wait. The usual causes: its disk is nearly full, merges are behind ([ClickHouse active parts](#clickhouse-active-parts)), or too many inserts run at once.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

Free disk space, then lower `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` in `config.env` so fewer inserts run at once, and run `npm start`.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Raise `clickhouse.persistence.size` when the disk is nearly full, and lower `app.telemetryFanInMaxConcurrentInserts` (and `worker.telemetryFanInMaxConcurrentInserts` with `worker.enabled`) so fewer inserts run at once. Then run `helm upgrade`.
:::

On the **ClickHouse** page of OneUptime Health, **ClickHouse capacity** shows the disks and what each table holds, and **Mutations and merges** shows the merges running and the settings that bound inserts and merges.

### ClickHouse mutations

ClickHouse failed to run mutations: the `ALTER TABLE ... DELETE` and `UPDATE` statements that retention and pruning use. A failed mutation is retried, and holds up the mutations after it on its table.

The **ClickHouse** page of OneUptime Health lists them under **Mutations and merges**, on every edition: each mutation ClickHouse has not finished, why each failed, and the statement that kills that one. Fix what failed it, often a full disk. To kill one that cannot succeed, run its statement with `clickhouse-client`, as below.

:::tabs
@tab Docker Compose
List the failed mutations, with why each failed:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Fix what `latest_fail_reason` names, often a full disk. To stop a mutation that cannot succeed, put the statement the page shows between the quotes:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
List the failed mutations, with why each failed:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Fix what `latest_fail_reason` names, often a full disk. To stop a mutation that cannot succeed, put the statement the page shows between the quotes:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### ClickHouse active parts

Each insert writes a part, and ClickHouse merges parts in the background. A partition with too many active parts means merges are behind; at 300 ClickHouse refuses inserts into it. The usual causes: many small inserts, or a ClickHouse short of CPU or disk speed for its merges.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime batches telemetry inserts already. Make the batches larger and fewer: set `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` in `config.env`, then run `npm start`. Inserts then run one after the other, each with what arrived in the meantime, and new telemetry shows up a second or two later. Give the server more CPU if merges still fall behind.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime batches telemetry inserts already. Make the batches larger and fewer when only one pod takes in telemetry: set `app.telemetryFanInMaxConcurrentInserts` to `1` (the same under `worker` with `worker.enabled`). Inserts then run one after the other, each with what arrived in the meantime, and new telemetry shows up a second or two later. With several of these pods, leave it at `4`: ClickHouse joins their inserts itself, and a lower number can make more parts. Give ClickHouse more CPU with `clickhouse.resources`. Then run `helm upgrade`.
:::

### ClickHouse disk

ClickHouse's disk is filling up. When it is full, ClickHouse stops saving telemetry.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Give the server's disk more space, or have OneUptime keep less: turn on automatic pruning under **ClickHouse capacity policy** on the **ClickHouse** page of OneUptime Health, and shorten the retention of the projects that send the most.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Raise `clickhouse.persistence.size` and run `helm upgrade`: the chart grows the volume in place when its storage class allows it. Or turn on automatic pruning under **ClickHouse capacity policy** on the **ClickHouse** page of OneUptime Health.
:::

A disk forecast to fill soon has the same fix: [When it fills](/docs/self-hosted/clickhouse-disk#when-it-fills) says how OneUptime forecasts it.

### ClickHouse schema

Each upgrade syncs ClickHouse's tables with the models of the release. The sync only adds: a column whose type differs from the model stays as it is, and a materialized view it cannot create is left out, so the telemetry that view fills stops filling. The **Migrations** page of OneUptime Health lists what the latest sync could not do. A data migration of the release may still change it. When none is left, open an issue on OneUptime's GitHub with what that page lists: changing a column, or rebuilding a view, is a data migration's job.

:::tabs
@tab Docker Compose
OneUptime syncs the schema as it starts. Read what the sync logged, and the column's type in ClickHouse:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
The chart's migrate Job syncs the schema, once for each `helm upgrade`. Read what the sync logged, and the column's type in ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

With `migrate.enabled: false`, the app pods sync it as they start: read `kubectl logs deploy/my-oneuptime-app --tail=2000` instead.
:::

### Audit log entries not stored

A worker stores each audit log entry in ClickHouse, and tries again for about a day when ClickHouse refuses it. The finding says how many entries, at least, are still not stored: the audit log's queue keeps the jobs that hold them, the latest 10,000 jobs, until a master admin retries or discards them, and the entries are stored nowhere else. First find out why ClickHouse refuses inserts, such as a disk with no room: see [When ClickHouse refuses telemetry](/docs/self-hosted/clickhouse-disk#when-clickhouse-refuses-telemetry). Once it accepts them, choose **Retry** under this finding on the first page of **OneUptime Health** in the Admin Dashboard. **Discard** removes them for good. See [When audit log entries could not be stored](/docs/self-hosted/architecture#when-audit-log-entries-could-not-be-stored).

:::tabs
@tab Docker Compose
`npm run doctor` says how many entries are not stored, until they are stored or discarded:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` says how many entries are not stored, until they are stored or discarded:

```bash
helm test my-oneuptime --logs
```
:::

## Telemetry and clocks

### Telemetry refused

OneUptime refuses telemetry it cannot keep up with, and tells senders to retry later. It refuses every project's telemetry while Valkey is using more than `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` of its memory. The buffer where telemetry waits for ClickHouse has limits of its own: see [Telemetry buffer nearly full](#telemetry-buffer-nearly-full). Monitors keep checking either way.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

For every project: give Valkey more memory with `VALKEY_MAX_MEMORY` in `config.env`. OneUptime keeps no telemetry and no background jobs there, so find what fills it, such as another program that uses the same Valkey. For one project: set its budgets on its **Ingestion Budgets** page. Then run `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

For every project: raise `valkey.master.resources.limits.memory`. OneUptime keeps no telemetry and no background jobs there, so find what fills it, such as another program that uses the same Valkey. For one project: set its budgets on its **Ingestion Budgets** page. Then run `helm upgrade`.
:::

### Telemetry buffer nearly full

Each OneUptime process that takes telemetry keeps it in a buffer on its own disk until ClickHouse stores it. When ClickHouse stores telemetry more slowly than it arrives, the buffer fills: from 85% full the process refuses every project's telemetry until the buffer is under 68% again, and from half full it refuses the telemetry of a project that holds half the buffer or more. Senders are told to retry later. Monitors keep checking either way.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Fix what slows ClickHouse down first: [ClickHouse insert backpressure](#clickhouse-insert-backpressure) and [ClickHouse disk](#clickhouse-disk) say how. For a project that holds most of the buffer, set its budgets on its **Ingestion Budgets** page. To let the buffer hold more while ClickHouse catches up, raise `TELEMETRY_FANIN_MAX_PENDING_BYTES` in `config.env`: the buffer may grow to four times it on disk. Then run `npm start`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Fix what slows ClickHouse down first: [ClickHouse insert backpressure](#clickhouse-insert-backpressure) and [ClickHouse disk](#clickhouse-disk) say how. For a project that holds most of the buffer, set its budgets on its **Ingestion Budgets** page. Each app pod has a buffer of its own: to let it hold more while ClickHouse catches up, raise `app.telemetryFanInMaxPendingBytes`, and the buffer may grow to four times it on the pod's disk. Then run `helm upgrade`.
:::

### Clocks disagree

The clock of OneUptime's app and the clock of a datastore differ. OneUptime compares the times both write, so monitors and probes can look late or offline, and charts can miss data. Turn on time sync, with chrony or systemd-timesyncd, wherever a clock is off.

:::tabs
@tab Docker Compose
Containers use the host's clock. Check it on the server, and on the datastore's host if it runs elsewhere:

```bash
timedatectl status
```

`System clock synchronized: no`: turn on time sync, for example `sudo timedatectl set-ntp true`.
@tab Kubernetes
Pods use their node's clock. Compare the app's and each datastore's with yours:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Turn on time sync on every node whose clock is off, and on the datastore's host if it runs outside the cluster.
:::

## Probes

### Probe batching

A probe runs many monitoring workers that each fetch few monitors at a time, so it asks PostgreSQL for work far more often than it needs to. Fewer workers that each fetch more monitors check as many with fewer queries.

:::tabs
@tab Docker Compose
`config.env` sets the two probes OneUptime runs: raise `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (for example to `50`) and lower `GLOBAL_PROBE_1_MONITORING_WORKERS`, and the same for `GLOBAL_PROBE_2_`. Then run `npm start`. A probe you run yourself takes `PROBE_MONITOR_FETCH_LIMIT` and `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Raise `probes.<name>.monitorFetchLimit` (for example to `50`) and lower `probes.<name>.monitoringWorkers` in your Helm values, then run `helm upgrade`. A probe you run yourself takes `PROBE_MONITOR_FETCH_LIMIT` and `PROBE_MONITORING_WORKERS`.
:::

### Probe ICMP pings

The probe cannot send native ICMP pings, so ping monitors fall back or fail. A probe needs the `NET_RAW` capability, or a `net.ipv4.ping_group_range` that includes its user.

See [What a probe needs to ping](/docs/probe/custom-probe#what-a-probe-needs-to-ping).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

OneUptime's probes `probe-1` and `probe-2` are given `NET_RAW`. If the finding names `no-new-privileges`, your Compose files are older than the probe's image: run `npm run update`, which brings both to the same release. A probe you run yourself: add `--cap-add NET_RAW` to its `docker run`, or `cap_add: [NET_RAW]` to its Compose service.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

The chart sets the sysctl `net.ipv4.ping_group_range` to `0 2147483647` for its probes' pods, so they ping without the `NET_RAW` capability. If a probe still cannot ping, add that sysctl to `probes.<name>.podSecurityContext.sysctls` in your Helm values: a list you set there replaces the chart's.
:::

### Probe synthetic browser

The probe cannot run synthetic browser checks, because no browser runner answers it. The browsers run in a second container beside the probe, `browser-runner`. The finding says what the probe found, and a synthetic monitor that no other probe checks is not checked until the browser runner answers.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` starts `browser-runner` beside `probe-1`: run it when the list has none. When its log says that port 4100 is in use, set `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` in `config.env` to a free port, then run `npm start`. A probe you run yourself, or `probe-2`, needs a browser runner of its own: see [Run synthetic monitors](/docs/probe/custom-probe#run-synthetic-monitors).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

The chart runs `browser-runner` in each probe's pod. When the pod has no such container, `probes.<name>.browserRunner.enabled` is `false` in your Helm values: set it to `true`, then run `helm upgrade`. A probe you run yourself needs a browser runner of its own: see [Run synthetic monitors](/docs/probe/custom-probe#run-synthetic-monitors).
:::

A probe older than 18.8 runs the browsers itself. Update it, or give it Chromium and at least 512 MiB of `/dev/shm`.

### Probe replica health

Copies of a probe are in trouble, so their monitors are checked late or not at all. Each kind of trouble is a finding of its own: it names the copies by hostname, and the one setting for that kind. Under **Probe replicas** on the **Global Probes** page of OneUptime Health, each copy of each connected probe is listed with its hostname, its version, when it last reported and what is wrong with it.

- **Dropped results**: the probe could not hand check results to OneUptime. OneUptime was restarting or out of reach, or answered busy while its queue was full, and the probe's log says which. No setting of the probe's brings them back: fix that, then restart the probe, as the count runs from when it started.
- **Synthetic checks waiting**: it has more synthetic checks than it runs at once. Let it run more, and give it the memory for them: up to 1.5 GiB each.
- **Device polls waiting**: it polls as many network devices at once as it may. Let it poll more, and give it the CPU to match.
- **Short of CPU**: it stalls, so its checks can time out and their monitors seem down. Give it more CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

Set these in `config.env` for `probe-1`, or the same with `GLOBAL_PROBE_2_` for `probe-2`, then run `npm start`:

- Synthetic checks waiting: raise `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Once it is set, `npm start` sets the probe no memory limit, so the server needs the memory.
- Device polls waiting: raise `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- Short of CPU: the probes have no CPU setting. Give the server more CPU, or lower `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Set these in your Helm values, then run `helm upgrade`:

- Synthetic checks waiting: raise `probes.<name>.syntheticMonitorMaxConcurrency`, and `probes.<name>.browserRunner.resources.limits.memory` to match, about 1.5 GiB for each. The probe runs as many at once as fit its memory limit, up to 4: while the limit holds it to fewer, raise the limit.
- Device polls waiting: raise `probes.<name>.networkDevicePollConcurrency`.
- Short of CPU: raise `probes.<name>.resources.requests.cpu`, and its CPU limit with it if it has one.
:::

A probe you run yourself takes `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` and `PROBE_MONITORING_WORKERS`.

### Probe clock

A global probe's clock was more than 30 seconds off OneUptime's when it checked in, by the amount the finding names. One-time codes it makes for monitors that sign in with them can fail, and the times it stamps on its checks are off by as much. Past five minutes it is a finding to fix. Turn on time sync, with chrony or systemd-timesyncd, where the probe runs.

:::tabs
@tab Docker Compose
OneUptime's probes `probe-1` and `probe-2` use the server's clock. Check it:

```bash
timedatectl status
```

`System clock synchronized: no`: turn on time sync, for example `sudo timedatectl set-ntp true`.
@tab Kubernetes
A probe's pods use their node's clock. Compare the probe's with the app's:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Turn on time sync on the node whose clock is off.
:::

### Probe internet access

A global probe reached the internet and then lost it. When it starts, and every ten minutes, it asks well-known sites over HTTPS, through its own proxy settings, and since the time the finding names it has reached none of them. Until it reaches them again, it holds the results of its failed checks of public addresses, so their monitors keep their status instead of each opening an incident, and it still reports its checks of private addresses. A **Test Monitor** run is never held. Restore the probe's way out to the internet: its firewall rules, its proxy (`HTTP_PROXY`, `HTTPS_PROXY`), its DNS resolver and its NAT gateway. A probe that has not reached the sites since it started is taken to be air-gapped, and reports its failed checks as before. A probe you run yourself reports them all with `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

To report every failed check of a public address instead of holding it while a global probe is offline, set `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` in `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` for `probe-2`) and run `npm start` on Docker Compose, or set `probes.<name>.holdResultsWhenOffline: false` in your Helm values and run `helm upgrade` on Kubernetes. In a network kept off the internet on purpose, turn the check itself off in the same places, with `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` or `probes.<name>.internetAccessCheckEnabled: false`: the probe then asks none of these sites, and this finding does not show for it.

The probe's log says when it lost its access, why, and when it reached the internet again:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### Probe agreement

A global probe failed most of its checks of monitors that other probes saw up in the last 10 minutes, so the way from this probe to those monitors is more likely at fault than the monitors. Only monitors that two or more probes check are counted. Compare what this probe can reach with what the other probes can: its firewall rules, proxy, DNS resolver and routes to those monitors' addresses. Its log says why each check failed:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### A global probe stopped reporting

A global probe has not reported since the time the finding names, while another global probe still reports. Its monitors are checked by their other probes only, and a monitor no other probe checks is not checked at all: the finding says how many of each. The usual causes: its container or pod stopped or keeps restarting, it cannot reach OneUptime's address, or the server no longer knows its key. If you no longer run it, move its monitors to another global probe with **Move Monitors** under **Settings > Global Probes**, then delete it there.

:::tabs
@tab Docker Compose
See whether it runs, and read why it stopped:

```bash
npm run ps
npm run logs -- probe-1
```

Then run `npm start` to start it again. For the second probe, use `probe-2`.
@tab Kubernetes
See whether it runs, and read why it stopped:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Then start it again with `kubectl rollout restart deploy/my-oneuptime-probe-one`. Each probe of the Helm values' `probes` runs as `my-oneuptime-probe-<key>`.
:::

## Address and certificates

**Network & domains**, under **OneUptime Health** in the Admin Dashboard, shows on one page what this section checks, with the fix of each thing that fails: your address opened the way visitors open it (its name, the host name and HTTPS it reaches OneUptime with, WebSockets, requests of 50 MB, OTLP over gRPC, HSTS and the certificate people get), how OneUptime tells visitors' addresses apart, how many custom domains the projects have, with how many of their certificates fail to renew or expire and why, and each service outside the server that its settings use, reached directly or through your outbound proxy. It asks only the hosts your settings name. It counts the custom domains without naming one: each is its project's, whose **Setup Health** says what is wrong with it. Opening the page shows what the checks last found, and runs them when none ran in the last day; **Run again** runs them now. **Copy for support** copies all of it, and the Support Bundle carries the same in `networkAndDomains`.

### Shared visitor address

Several people signed in from one private network address. OneUptime counts a visitor by their address, so it counts them as one: one person's failed sign-ins can lock the others out. Usually something in front of OneUptime hands it every visitor from an address of its own. Nothing needs to change if these people share one computer or one VPN.

A proxy of your own can pass each visitor's address on, but OneUptime can trust it only while the proxy is the only way in: anyone who reaches OneUptime around the proxy chooses the address OneUptime sees. So make the proxy the only way in first, then count it.

:::tabs
@tab Docker Compose
Without a proxy of your own, it is Docker: it hands OneUptime everyone who comes over IPv6 from one address. Turn IPv6 on for OneUptime's network, as [Visitor addresses](/docs/installation/docker-compose#visitor-addresses) shows.

Behind a proxy of your own on this server, publish OneUptime's ports on the loopback address only, so that visitors reach it through the proxy alone. Then count the proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` counts your proxy and OneUptime's ingress: add one for each further proxy that appends to `X-Forwarded-For`, such as a CDN. Then run `npm start`. With the proxy on another machine, let only the proxy reach ports 80 and 443, with your firewall. [Use your own reverse proxy](/docs/installation/docker-compose#use-your-own-reverse-proxy) has each step. A load balancer that ends each connection itself, such as DigitalOcean's or Hetzner's, adds no `X-Forwarded-For`: have it send the PROXY protocol, and set `INGRESS_PROXY_PROTOCOL=true` with its addresses in `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, as [Behind a load balancer that sends the PROXY protocol](/docs/installation/docker-compose#behind-a-load-balancer-that-sends-the-proxy-protocol) shows.
@tab Kubernetes
With the chart's gateway Service as a `LoadBalancer` or `NodePort`, keep each visitor's address on the way to the gateway. Set this in your Helm values, then run `helm upgrade`:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Behind your own ingress controller (`ingress.enabled`), set `externalTrafficPolicy: Local` on the controller's own Service instead. The chart makes the gateway's Service internal, so that the controller is the only way in, and sets `trustedProxyHops` for the controller's class.

A load balancer that ends the connection itself, such as an AWS Classic Load Balancer, shows its own address whatever the policy: have it send the PROXY protocol, and set `nginx.proxyProtocol.enabled: true` with its addresses in `nginx.proxyProtocol.trustedAddresses`, as [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) in the chart's guide shows; or put an ingress controller that reads the PROXY protocol in front, and bring people in through the chart's Ingress. Do not raise `trustedProxyHops` to make up for a shared address: past the proxies a visitor really passes through, it reads an entry the visitor writes.
:::

### Live updates

Pages update on their own through a connection to `/realtime/socket`. A proxy in front of OneUptime that does not pass the `Upgrade` and `Connection` headers on stops WebSockets; one that closes connections that stay open cuts them; one that spreads a page's long-polling requests across App servers breaks the fallback. When none of a whole day's connections had a WebSocket, OneUptime says a proxy in front of it blocks WebSockets, with the fix for the proxy [the address check](#the-proxy-in-front-of-oneuptime) last named; one WebSocket connection clears it.

:::tabs
@tab Docker Compose
Your proxy must pass the `Upgrade` and `Connection` headers on for `/realtime/socket`, and keep connections open for longer than a minute. [Configure the proxy](/docs/installation/docker-compose#configure-the-proxy) has the settings for Caddy, NGINX and Traefik.
@tab Kubernetes
OneUptime's gateway passes WebSockets on. Behind your own ingress controller, raise its read and send timeouts above a minute, and let it pass WebSockets on: see [Live updates do not reach the browser](/docs/installation/kubernetes#live-updates-do-not-reach-the-browser).
:::

### The proxy in front of OneUptime

`npm run doctor` and `diagnose.sh` have OneUptime open the address people open, through whatever stands in front of it, the way browsers and exporters do. Each thing that does not get through is a finding, with the line to change in the proxy that answered:

- **The host name.** OneUptime tells its own address, status pages and custom domains apart by the `Host` header, so the proxy must pass on the one the browser sent. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** A proxy that ends TLS must send `X-Forwarded-Proto: https`, or OneUptime writes `http://` links and does not keep sign-in cookies on HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Live updates open a WebSocket on `/realtime/`. Without one, pages fall back to long-polling, which is slower and needs each page's requests to reach the same App server. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` and `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, under **Network**.
- **Requests of 50 MB.** OneUptime takes requests of up to 50 MB: attachments, probes' screenshots, telemetry batches. Nginx refuses more than 1 MB unless told otherwise: `client_max_body_size 50M;`. ingress-nginx: the annotation `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP over gRPC.** Nothing to change unless exporters send OTLP over gRPC to this address. Then the proxy must speak HTTP/2, set up as [Through your own proxy](/docs/installation/docker-compose#through-your-own-proxy) says.

OneUptime tells the proxy by its answers: its `Server` and `Via` headers, and its error pages. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare, and AWS's and Google Cloud's load balancers each get their own line; any other gets the lines of the usual ones. The check sends about 55 MB through the proxy, of which OneUptime keeps nothing. A `HOST` of the server's own, such as `localhost`, is not checked.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Change the line a finding names in your proxy, reload the proxy, then run `npm run doctor` again. [Configure the proxy](/docs/installation/docker-compose#configure-the-proxy) has configurations for Caddy and Nginx that let everything through. Without a proxy of your own, OneUptime's ingress answers, and lets everything through.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` runs the check from an app pod, through whatever fronts the release: [Check your installation](/docs/installation/kubernetes#check-your-installation) says how to get it. The chart's gateway lets everything through, and so does an ingress controller of the `nginx` class (`ingress.enabled`), with the annotations the chart sets on its Ingress. For another class, add what its controller needs to `ingress.annotations` in your Helm values, then run `helm upgrade` and `diagnose.sh` again. A load balancer or CDN in front of the cluster is set up in its own console.
:::

### TLS certificate

The certificate for one of OneUptime's domains has expired, so browsers refuse it. OneUptime renews the certificates it got from Let's Encrypt itself; when renewal fails, the usual causes are a DNS record that no longer points at the server, or ports 80 and 443 that Let's Encrypt cannot reach.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Point the domain's DNS record at the server, open ports 80 and 443 to the internet, then run `npm start`.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Point the domain's DNS record at the cluster's load balancer, and let Let's Encrypt reach ports 80 and 443. With cert-manager, `kubectl describe certificate` says why it did not renew.
:::

### Custom domain certificates

OneUptime cannot renew the certificates of some projects' custom domains, for a cause on this server: port 80 is closed to the internet, this server cannot reach Let's Encrypt, or its Let's Encrypt account has reached a limit. The finding opens once the renewals have failed for a day and a certificate has less than three weeks left, so there is time before browsers refuse the domain. A domain that fails for a reason of its own, such as its DNS record, is not counted: its Project Owners are emailed instead.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Open port 80 to the internet, in the server's firewall and at your cloud provider, and have it reach OneUptime: a proxy in front has to pass `/.well-known/acme-challenge/` on. Let the server reach `acme-v02.api.letsencrypt.org` over HTTPS.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Let Let's Encrypt reach port 80 of the cluster's load balancer, and have a proxy in front of OneUptime pass `/.well-known/acme-challenge/` on. Let OneUptime's pods reach `acme-v02.api.letsencrypt.org` over HTTPS.
:::

There is nothing to restart: OneUptime tries again by itself, at most six hours after the last attempt. **Network & domains** counts the custom domains that still fail to renew, by reason.

### TLS certificate verification

`NODE_TLS_REJECT_UNAUTHORIZED=0` turns off certificate checks for every HTTPS connection OneUptime makes, so anyone on the network can read and change what it sends. Trust the certificate authority your network uses instead, with one setting: [Trust your own certificate authority](/docs/self-hosted/private-network-access#trust-your-own-certificate-authority) has each step.

:::tabs
@tab Docker Compose
Remove `NODE_TLS_REJECT_UNAUTHORIZED` from the `docker-compose.override.yml` that sets it: `config.env` passes it, and `NODE_EXTRA_CA_CERTS`, to no container. Put your certificate authority's certificate in a PEM file on the server, and name it with `TRUSTED_CA_CERTIFICATES_FILE` in `config.env`. Then run `npm start`.
@tab Kubernetes
Set `ssl.skipVerification` to `false`, and remove `NODE_TLS_REJECT_UNAUTHORIZED` from any `extraEnv`. Give your certificate authority's certificate in `ssl.trustedCaBundle`, which mounts it in every pod that runs OneUptime's code. Then run `helm upgrade`.
:::

### Your own certificate authority

OneUptime trusts the certificate authorities of your own it is given, besides the public ones: for an SMTP relay, an SSO provider, a webhook, a monitored site or a proxy that inspects TLS. The finding says that the file of them could not be read or holds no certificate, so OneUptime refuses the servers they signed, or that one of them expires soon or has expired.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

The second command lists the certificates in the file `TRUSTED_CA_CERTIFICATES_FILE` names: each one's expiry, then its subject. Put your certificate authorities' certificates in that file as PEM, renewed ones included, and let everyone read it (`chmod 644`). Then restart OneUptime: `npm stop`, then `npm start`. `npm run doctor` checks the file too.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

The last command lists the certificates in the bundle: each one's expiry, then its subject; with `ssl.trustedCaBundle.pem`, put them in `ca.pem` yourself; with a key other than `ca.crt`, name it in place of `ca\.crt`. Put your certificate authorities' certificates in the bundle as PEM, renewed ones included. Then run `helm upgrade`, and restart OneUptime's pods when the bundle is a ConfigMap or Secret of yours: they read it as they start.
:::

[Trust your own certificate authority](/docs/self-hosted/private-network-access#trust-your-own-certificate-authority) has each step.

## Settings, license and messaging

### Environment configuration

A setting OneUptime read at start has a value it cannot use, so it fell back to the default. The finding names each setting.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Fix the value in `config.env`: a number where a number is expected, `true` or `false` for a switch. Then run `npm start`.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Fix the value in your Helm values, then run `helm upgrade`.
:::

### Startup migration

Each time OneUptime starts, and in each migrate Job on Kubernetes, its startup migrations apply what the environment sets, such as the LLM provider of `GLOBAL_LLM_PROVIDER_*`. One that fails is skipped so that OneUptime still starts, and what it applies did not apply. Its error, on the **Migrations** page of OneUptime Health and in the log, names what to fix, most often a setting. The finding is gone once the migration runs without failing.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

Fix the setting in `config.env`, then run `npm start`: OneUptime runs its startup migrations as it starts.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Fix the value in your Helm values and run `helm upgrade`, or, when no value changes, restart the app pods: each runs the startup migrations as it starts.
:::

### Two-factor authentication for master admins

A master admin can change every setting of this server and manage every project and user, so a stolen password would be enough to take it over. The finding names each master admin a password alone signs in. Each of them turns on two-factor authentication on their own profile in the Dashboard, as [Turn on two-factor authentication](/docs/introduction/your-account#turn-on-two-factor-authentication) shows. Or turn on **Require two-factor authentication of every master admin** in **Admin Dashboard > Settings > Authentication**: each of them then sets up an authenticator app or a security key at their next sign-in. Until they all have, the finding names nobody: it says how many have yet to, and there is nothing for you to do. Master admins whose accounts single sign-on made are left out: their identity provider asks for the second factor.

:::tabs
@tab Docker Compose
`npm run doctor` names the master admins a password alone still signs in. Run it again once they have turned two-factor authentication on:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` names the master admins a password alone still signs in. Run it again once they have turned two-factor authentication on:

```bash
helm test my-oneuptime --logs
```
:::

### Enterprise license

The Enterprise license has expired or is not valid, so the Enterprise Edition's features are restricted. Open **Settings > License** in the Admin Dashboard to see it, and renew or replace it there. The Community features keep working.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### Messaging channel

Notifications through one of the server's messaging channels, such as WhatsApp or Telegram, are failing, with the error the finding names. Check the channel's credentials on its page under **Settings** in the Admin Dashboard, and send a test message from there.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### Custom channel

Pages through one of the server's custom channels have not got through since the time the finding names. The channel's **Status**, on **Settings > Custom Channels** in the Admin Dashboard, says why: the status its service answered, or that the service did not answer in time, refused the connection, has a host name that is not found, or a TLS certificate OneUptime refuses. Fix the service, then select **Send test** there: the next page or test that gets through clears the finding. See [When a channel stops delivering](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering).

To see whether OneUptime reaches the service, ask from OneUptime's own server. Any HTTP status, even an error status, means it does; otherwise the error says why not:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
```
:::

### Slack and Microsoft Teams

The Slack and Microsoft Teams apps' settings are the server's, so when one stops working, it stops in every project at once. Each finding says what is wrong, with its fix, and links its app's guide: [Slack](/docs/self-hosted/slack-integration#when-oneuptime-health-says-the-slack-app-does-not-work) or [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#when-oneuptime-health-says-the-microsoft-teams-app-does-not-work). Copy the values again from your Slack app's page at api.slack.com, or from the app registration in the Azure portal, then set them:

:::tabs
@tab Docker Compose
```ini title="config.env"
SLACK_APP_CLIENT_ID=
SLACK_APP_CLIENT_SECRET=
SLACK_APP_SIGNING_SECRET=
MICROSOFT_TEAMS_APP_CLIENT_ID=
MICROSOFT_TEAMS_APP_CLIENT_SECRET=
MICROSOFT_TEAMS_APP_TENANT_ID=
```

Then run `npm start`.
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId:
  clientSecret:
  signingSecret:
microsoftTeamsApp:
  clientId:
  clientSecret:
  tenantId:
```

Then run `helm upgrade`.
:::

### Outage notifications reach nobody

When this server's email stops working, OneUptime cannot tell the master admins by email. It tells them by push, on each device they signed in to the OneUptime app on, or by SMS, to the number given in the **Outage Notifications** card under **OneUptime Health** in the Admin Dashboard. The finding says neither would reach anybody: no master admin has a device push reaches, and no number is texted. Sign in to the OneUptime app as a master admin, or give a number to text on that card, which goes through the server's own SMS settings. Then select **Send Test** there: it says what each way did. See [Be told when email or the probes stop](/docs/emails/email-providers#be-told-when-email-or-the-probes-stop).

:::tabs
@tab Docker Compose
`npm run doctor` says so until push or SMS would reach a master admin:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` says so until push or SMS would reach a master admin:

```bash
helm test my-oneuptime --logs
```
:::

### On-call pages failing

On-call pages failed to deliver in the last hour, across every project: the finding says how many, and the codes the providers answered with. **Delivery**, under **OneUptime Health** in the Admin Dashboard, lists each code with what it means, how many projects it affects, and whether those pages went through the server's settings or a project's own. Fix the settings or the provider account the code names: the server's on their page under **Settings** in the Admin Dashboard, and a project's own Twilio account, SMTP server or workspace connection in that project. Each message, and what the provider answered, is in its project's [notification logs](/docs/notifications/notification-logs).

The finding clears an hour after the failures stop:

:::tabs
@tab Docker Compose
`npm run doctor` lists it until then:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` lists it until then:

```bash
helm test my-oneuptime --logs
```
:::

### On-call policies that do not start

On-call policy runs could not be started in the last hour, so they paged nobody: the finding says how many. A run does not start when, for example, the database times out or its policy was deleted a moment before. The log names each run's policy, the incident, alert or episode it was for, and why, on a line with `could not be started`. That record's on-call tab shows the runs that did start: page anyone else it needs by hand. The finding clears an hour after the last run that did not start.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Read `npm run logs -- worker` too when the `worker` containers run.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Read `kubectl logs deploy/my-oneuptime-worker` too with `worker.enabled`.
:::

### Email bounces and spam complaints

The server's own mail service reported that too many of the emails the server sent in the last 24 hours bounced for good, or were marked as spam: see [Read bounces and spam complaints](/docs/emails/email-providers#read-bounces-and-spam-complaints). Mail services review an account whose bounce rate reaches 5% or whose complaint rate passes 0.1%, and Amazon SES may pause one at 10% or 0.5%: then every email the server sends fails. Both rates are on the **Bounces and Spam Complaints** card, on **Settings > Notifications > Emails** in the Admin Dashboard.

- Bounces: **Addresses the mail server refused**, on the same page, lists each address that bounced, and each project's **Email Log** marks the emails that did. Take those addresses off status page subscribers and notification methods.
- Spam complaints: send status page emails only to subscribers who asked for them, and keep unsubscribing one click away.

The rates count only the events the server took. A post it refused, and an event it could not save, are in the app's log:

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Seen from the host and the cluster

OneUptime checks itself from inside, so it cannot see a container of its own that keeps restarting, the server's disk filling up, or a pod that never starts. The scheduled doctor checks those from outside, and reports what it finds to OneUptime Health: under **Seen from the host** on Docker Compose, and **Seen from the cluster** on Kubernetes, each with the time of its last report. A finding to fix is told to the master admins once, as OneUptime's own findings are. A report holds each finding's words and fix, and never a log line or a setting.

- On Docker Compose, `npm start` schedules `npm run doctor -- --report` every 15 minutes, with a systemd timer, or a cron line where it cannot use systemd. `DOCTOR_SCHEDULE` in `config.env` says how often: `5m`, `10m`, `15m`, `30m` or `1h`, or `off`.
- On Kubernetes, the Helm chart's doctor CronJob runs `diagnose.sh` in OneUptime's namespace every 15 minutes. Its role reads OneUptime's pods, events, Jobs, Deployments, volume claims and autoscalers there, and neither a secret, a log nor a shell. `doctor.schedule.everyMinutes` in your Helm values says how often, and `doctor.schedule.enabled: false` turns it off.

### Seen from the host or the cluster

Each finding gives what the doctor found, and its fix. A check that could not run is listed under them, with the reason and what to do. When the doctor could check nothing, that is the finding, with the reason and what it needs. Run the doctor to see each in full:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Fix what it says. The next report leaves out what is fixed, and the finding goes.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Fix what it says. The CronJob's next report leaves out what is fixed, and the finding goes.
:::

### No report from the scheduled doctor

OneUptime Health says so when no report came for twice the schedule: what only the host or the cluster sees is not checked until one comes.

:::tabs
@tab Docker Compose
See whether the schedule runs, and why a run did not report:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Without systemd, `crontab -l` shows its line, or `/etc/cron.d/oneuptime-doctor` as root. `npm start` puts the schedule back. To stop it, set `DOCTOR_SCHEDULE=off` in `config.env` and run `npm start`.
@tab Kubernetes
See the CronJob's last runs, and read one's log:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

A Job that failed says why in its log. While OneUptime is being installed or upgraded, a run that finds it not ready yet ends without an error, and the next run checks again. Kubernetes deletes a failed Job a day after it ended.

To stop it, set `doctor.schedule.enabled` to `false` in your Helm values and run `helm upgrade`. OneUptime Health stops waiting for its reports 7 days after the last one.
:::

## Checks that could not run

OneUptime says when it could not read what it checks, rather than call it healthy: the clocks of its datastores, whether it refuses telemetry, or whether `ENCRYPTION_SECRET` is the key the database was encrypted with. The reason is in the app's log, on a line that names `AdminHealth`. Most often a datastore did not answer: fix that finding first. Then choose **Re-check**.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## Findings with a guide of their own

These findings link to the guide that covers them, for Docker Compose and Kubernetes:

| Finding | Guide |
| --- | --- |
| Database migrations failed or still running, and an upgrade that stopped | [Run the migrations again](/docs/installation/upgrading#run-the-migrations-again) |
| Background jobs, queue workers, scheduled jobs and OneUptime's own checks | [When no server works the queues](/docs/self-hosted/architecture#when-no-server-works-the-queues) |
| Background jobs that keep failing | [When background jobs keep failing](/docs/self-hosted/architecture#when-background-jobs-keep-failing) |
| Scheduled jobs that do not run, keep failing or are skipped | [When a scheduled job stops or keeps failing](/docs/self-hosted/architecture#when-a-scheduled-job-stops-or-keeps-failing) |
| Process restarts, memory, event loop and missing processes | [When a process keeps restarting](/docs/self-hosted/architecture#when-a-process-keeps-restarting) |
| Mixed versions, settings that differ between pods, and a global probe's release | [When parts of OneUptime run different releases or settings](/docs/self-hosted/architecture#when-parts-of-oneuptime-run-different-releases-or-settings) |
| Global Runners | [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating) |
| ClickHouse refused inserts, read-only tables, Keeper and distributed inserts | [When ClickHouse refuses telemetry](/docs/self-hosted/clickhouse-disk#when-clickhouse-refuses-telemetry) |
| Telemetry past its retention | [Telemetry past its retention](/docs/self-hosted/clickhouse-disk#telemetry-past-its-retention) |
| ClickHouse disk forecast to fill | [When it fills](/docs/self-hosted/clickhouse-disk#when-it-fills) |
| Heartbeat | [Watch OneUptime from outside](/docs/installation/docker-compose#watch-oneuptime-from-outside), on [Kubernetes](/docs/installation/kubernetes#watch-oneuptime-from-outside) |
| Not receiving, and lost telemetry | [When OneUptime is not receiving data](/docs/monitor/when-oneuptime-is-not-receiving) |
| Global probes behind, and probe scheduling | [A probe is behind](/docs/probe/custom-probe#a-probe-is-behind) |
| Address, and the certificate people get at it | [Turn on HTTPS](/docs/installation/self-hosting-guide#turn-on-https) |
| DNS and network | [Other outbound connections](/docs/self-hosted/private-network-access#other-outbound-connections) |
| Encryption secret | [When ENCRYPTION_SECRET does not match the database](/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database), and [Rotate ENCRYPTION_SECRET](/docs/self-hosted/secrets#rotate-encryption_secret) for the one OneUptime shipped |
| Global probe registration | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Cluster key | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Datastore passwords | [Datastore passwords](/docs/self-hosted/secrets#datastore-passwords) |
| Incoming email | [Configure OneUptime](/docs/self-hosted/sendgrid-inbound-email#configure-oneuptime) |
| Twilio callbacks refused | [Configure network access](/docs/self-hosted/twilio-integration#3-configure-network-access) |
| Twilio callbacks that do not reach this server | [Publish callbacks from a private deployment](/docs/self-hosted/twilio-integration#publish-callbacks-from-a-private-deployment) |
| Helm chart, on Kubernetes | [What the chart warns about](/docs/installation/kubernetes#what-the-chart-warns-about) |
| Telemetry writes | [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) |
| Version, an upgrade in progress, and a database a newer version migrated | [Upgrading](/docs/installation/upgrading), on the standalone quickstart [Update the quickstart](/docs/installation/docker-compose#update-the-quickstart) |
| Datastore versions: older than OneUptime runs on, at their end of life, or newer than OneUptime is tested on | [Datastore versions](/docs/installation/upgrading#datastore-versions) |
