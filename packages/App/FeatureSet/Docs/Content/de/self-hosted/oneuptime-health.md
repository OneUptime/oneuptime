# OneUptime-Zustand

OneUptime prüft sich alle 5 Minuten selbst: seine Datenbanken, seine Hintergrundjobs, seine Sonden, seine Adresse und seine Einstellungen. Was Aufmerksamkeit braucht, steht oben auf der Seite **OneUptime-Zustand** im Admin-Dashboard, das Schlimmste zuerst. Auf dem Server geben `npm run doctor` mit Docker Compose sowie `helm test` und `diagnose.sh` auf Kubernetes dieselben Befunde aus. Jeder Befund verlinkt auf seinen Abschnitt auf dieser Seite oder auf die Anleitung, die ihn vollständig behandelt.

:::cards
- [Bevor Sie beginnen](#bevor-sie-beginnen): Wo die Befunde aufgelistet sind, und die Befehle, die diese Seite verwendet.
- [Datenspeicher, die nicht antworten](#datenspeicher-die-nicht-antworten): PostgreSQL, ClickHouse und Valkey.
- [Zustand von PostgreSQL](#zustand-von-postgresql): Verbindungen, der Pool von OneUptime, Warten auf Sperren, lange Transaktionen, aufgeblähte Tabellen, Alter der Transaktions-IDs, der Datenträger und die Replikations-Slots, das Lesereplikat, ein Pooler und das TLS-Zertifikat von PostgreSQL.
- [Zustand von Valkey](#zustand-von-valkey): Seine Verdrängungsrichtlinie, sein Arbeitsspeicher, seine Verbindungen und das Speichern auf dem Datenträger.
- [Zustand von ClickHouse](#zustand-von-clickhouse): Abgewiesene Einfügungen, Mutationen, Parts, sein Datenträger und sein Schema.
- [Telemetrie und Uhren](#telemetrie-und-uhren): Abgewiesene Telemetrie und Uhren, die nicht übereinstimmen.
- [Sonden](#sonden): Batching, Pings, der synthetische Browser und Replikate.
- [Address and certificates](#adresse-und-zertifikate): Visitor addresses, live updates, the proxy in front of OneUptime, TLS, your own certificate authority and custom domains' certificates.
- [Einstellungen, Lizenz und Nachrichten](#einstellungen-lizenz-und-nachrichten): Umgebungsvariablen, Migrationen beim Start, die Zwei-Faktor-Authentifizierung der Master-Admins, die Enterprise-Lizenz, Nachrichtenversand und benutzerdefinierte Kanäle sowie Slack und Microsoft Teams.
- [Seen from the host and the cluster](#seen-from-the-host-and-the-cluster): What the scheduled doctor found on the server or in the cluster, and when its reports stop.
- [Prüfungen, die nicht laufen konnten](#prüfungen-die-nicht-laufen-konnten): Wenn OneUptime nicht lesen konnte, was es prüft.
- [Befunde mit eigener Anleitung](#befunde-mit-eigener-anleitung): Migrationen und Upgrades, Hintergrundjobs und geplante Jobs, Prozesse und Releases, die abgewiesenen Einfügungen und die Aufbewahrung von ClickHouse, die Geheimnisse, der Heartbeat, das Netzwerk, die Callbacks von Twilio und Updates.
:::

## Bevor Sie beginnen

Befehle für Docker Compose laufen auf dem Server, in dem Ordner, in dem OneUptime installiert wurde. Befehle für Kubernetes verwenden den Release-Namen `my-oneuptime`, wie in [Kubernetes und Helm](/docs/installation/kubernetes): Setzen Sie Ihren an seine Stelle, und fügen Sie jedem `-n <namespace>` hinzu, wenn OneUptime nicht im aktuellen Namespace von kubectl läuft. Die Befehle erreichen das PostgreSQL, ClickHouse und Valkey, die mit OneUptime geliefert werden. Betreiben Sie Ihre eigenen, führen Sie dieselben Abfragen mit Ihrem eigenen Client aus.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs --services=app
```
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` gibt dasselbe aus und prüft außerdem die Pods, die Volumes und den Ingress: siehe [Fehlerbehebung](/docs/installation/kubernetes#fehlerbehebung).
:::

## Datenspeicher, die nicht antworten

### PostgreSQL antwortet nicht

PostgreSQL enthält Projekte, Monitore, Vorfälle, Statusseiten und Benutzer. Solange es nicht antwortet, kann OneUptime nichts lesen oder speichern. Die üblichen Ursachen, die wahrscheinlichste zuerst: Sein Container oder Pod ist angehalten oder startet immer wieder neu, sein Datenträger ist voll, das Passwort, mit dem sich OneUptime verbindet, ist nicht das von PostgreSQL, ihm ist der Arbeitsspeicher ausgegangen, oder jede Verbindung ist belegt.

When the finding says PostgreSQL's disk is full, see [PostgreSQL disk](#postgresql-disk). When it says OneUptime's pool is full while PostgreSQL answers, PostgreSQL runs: see [PostgreSQL connection pool](#postgresql-connection-pool).

:::tabs
@tab Docker Compose
Prüfen Sie, ob es läuft, und lesen Sie, warum es angehalten hat:

```bash
npm run ps
npm run logs --services=postgres
df -h
```

Ein voller Datenträger: Geben Sie Platz auf dem Server frei und führen Sie dann `npm start` aus. `password authentication failed` im Log: Setzen Sie `DATABASE_PASSWORD` in `config.env` auf das Passwort zurück, mit dem PostgreSQL angelegt wurde, und führen Sie dann `npm start` aus. Andernfalls führen Sie `npm start` aus, um es erneut zu starten.
@tab Kubernetes
Prüfen Sie, ob es läuft, und lesen Sie, warum es angehalten hat:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` in `kubectl describe`: Erhöhen Sie `postgresql.primary.resources.limits.memory` in Ihren Helm-Werten. Ein voller Datenträger: Erhöhen Sie `postgresql.primary.persistence.size`. Führen Sie dann `helm upgrade` aus. Mit Ihrem eigenen PostgreSQL (`externalPostgres`) prüfen Sie, ob es läuft und ob dieser Cluster es erreicht.
:::

### ClickHouse antwortet nicht

ClickHouse enthält Logs, Metriken, Traces und Monitorergebnisse. Solange es nicht antwortet, wird nichts davon gespeichert. Die üblichen Ursachen: Sein Container oder Pod ist angehalten, sein Datenträger ist voll, oder ihm ist der Arbeitsspeicher ausgegangen.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=clickhouse
df -h
```

Ein voller Datenträger: Geben Sie Platz auf dem Server frei, schalten Sie auf der Seite **ClickHouse** unter „OneUptime-Zustand“ die automatische Bereinigung ein und führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` in `kubectl describe`: Erhöhen Sie `clickhouse.resources.limits.memory`. Ein voller Datenträger: Erhöhen Sie `clickhouse.persistence.size`. Führen Sie dann `helm upgrade` aus.
:::

### Valkey antwortet nicht

Valkey enthält die Warteschlangen der Hintergrundjobs und die Live-Aktualisierungen. Solange es nicht antwortet, stehen Hintergrundjobs und Live-Aktualisierungen still. Wenn die Warteschlangen auf einem eigenen Valkey laufen (`VALKEY_QUEUE_HOST` oder `valkey.queue.enabled` in den Helm-Werten), nennt der Befund **Warteschlangen-Valkey**, und die Telemetrie-Ingestion und die Aktualisierungen der Sonden stehen ebenfalls still. Die üblichen Ursachen: Sein Container oder Pod ist angehalten, ihm ist der Arbeitsspeicher ausgegangen, oder das Passwort, mit dem sich OneUptime verbindet, ist nicht das von Valkey.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Der letzte Befehl antwortet mit `PONG`, wenn Valkey funktioniert. Führen Sie `npm start` aus, um es erneut zu starten. Mit Ihrem eigenen Valkey prüfen Sie, ob `VALKEY_HOST` und `VALKEY_QUEUE_HOST` in `config.env` es nennen und ob der Server es erreicht.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0 my-oneuptime-valkey-queue-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

Einen Pod `my-oneuptime-valkey-queue-0` gibt es nur mit `valkey.queue.enabled`. `OOMKilled` in `kubectl describe pod`: Erhöhen Sie `valkey.master.resources.limits.memory` (`valkey.queue.master.resources.limits.memory` für das Warteschlangen-Valkey) und führen Sie dann `helm upgrade` aus.
:::

## Zustand von PostgreSQL

### PostgreSQL-Verbindungen

PostgreSQL ist nahe an `max_connections`. Sobald jede Verbindung belegt ist, lehnt es neue ab, und Anfragen und Hintergrundjobs schlagen fehl.

OneUptime Health counts every connection against what OneUptime's role can open, and judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 80% it is worth a look: Capacity says it is near its limit and emails the master admins. From 90% it is something to fix: the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once the count is back under 80%.

:::tabs
@tab Docker Compose
Sehen Sie nach, wer die Verbindungen hält:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Betreiben Sie PgBouncer: Starten Sie das Profil `pgbouncer` von `docker-compose.scale.yml`, mit `DATABASE_HOST=pgbouncer` und `DATABASE_PORT=6432` in `config.env`. Oder erhöhen Sie `POSTGRES_MAX_CONNECTIONS` in `config.env`. Führen Sie dann `npm start` aus.
@tab Kubernetes
Sehen Sie nach, wer die Verbindungen hält:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Setzen Sie `pgbouncer.enabled: true` in Ihren Helm-Werten. Oder erhöhen Sie `max_connections` von PostgreSQL und senken Sie `deployment.databaseMaxOpenConnections`, die Verbindungen, die jeder Pod öffnet. Führen Sie dann `helm upgrade` aus.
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

### Warten auf Sperren in PostgreSQL

Abfragen warten auf Sperren, die andere Abfragen halten. Anfragen und Hintergrundjobs, die dieselben Zeilen brauchen, warten mit ihnen. Die übliche Ursache ist eine lange Transaktion oder eine Abfrage, die ein angehaltener Prozess weiterlaufen ließ.

Die Seite **PostgreSQL** unter „OneUptime-Zustand“ listet sie im Abschnitt **Warten auf Sperren** auf, in jeder Edition: jede wartende Abfrage, die Abfrage, die ihre Sperre hält, und die Anweisungen, die diese beenden. Führen Sie sie wie unten mit `psql` aus: Die erste bricht die Abfrage ab, und die zweite beendet ihre Verbindung, was auch eine offen gelassene Transaktion beendet.

:::tabs
@tab Docker Compose
Listen Sie jede wartende Abfrage auf, die Abfrage, die sie blockiert, und wie lange sie schon wartet:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beenden Sie die blockierende Abfrage mit ihrer `blocking_pid`, zuerst behutsam:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Listen Sie jede wartende Abfrage auf, die Abfrage, die sie blockiert, und wie lange sie schon wartet:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beenden Sie die blockierende Abfrage mit ihrer `blocking_pid`, zuerst behutsam:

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

### Alter der Transaktions-IDs in PostgreSQL

PostgreSQL nummeriert Transaktionen und muss alte Zeilen einfrieren, bevor die Nummern ausgehen. Wenn Autovacuum nicht hinterherkommt, wächst die älteste Transaktions-ID auf das Limit zu, an dem PostgreSQL keine Schreibvorgänge mehr annimmt, um die Daten zu schützen. Die üblichen Ursachen: Autovacuum ist aus oder zu langsam, oder eine Transaktion, die lange offen geblieben ist, hindert es daran, Zeilen einzufrieren.

:::tabs
@tab Docker Compose
Sehen Sie das Alter jeder Datenbank, die ältesten Tabellen und Transaktionen, die offen bleiben:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beenden Sie eine Transaktion, die seit Stunden offen ist, mit `pg_terminate_backend(<pid>)`, und frieren Sie die ältesten Tabellen ein:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Sehen Sie das Alter jeder Datenbank, die ältesten Tabellen und Transaktionen, die offen bleiben:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beenden Sie eine Transaktion, die seit Stunden offen ist, mit `pg_terminate_backend(<pid>)`, und frieren Sie die ältesten Tabellen ein:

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

### Lesereplikat von PostgreSQL

OneUptime sendet Abfragen, die nur lesen, an ein Lesereplikat, und das Replikat antwortet nicht, daher gehen sie stattdessen an den Primärserver. Es geht nichts verloren, aber der Primärserver erledigt die ganze Arbeit.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` und `DATABASE_READ_REPLICA_PORT` in `config.env` nennen das Replikat. Sehen Sie nach, was sie enthalten und warum die App es nicht erreichen konnte:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs --services=app | grep -i replica
```

Starten Sie das Replikat oder korrigieren Sie seine Adresse, und führen Sie dann `npm start` aus. Um es nicht mehr zu verwenden, leeren Sie `DATABASE_READ_REPLICA_HOST` und führen `npm start` aus.
@tab Kubernetes
Mit CloudNativePG richtet das Chart OneUptime auf seinen schreibgeschützten Service aus, wenn `postgresOperator.cnpg.instances` größer als 1 ist. Mit Ihrem eigenen PostgreSQL nennen `externalPostgres.readReplica.host` und `externalPostgres.readReplica.port` das Replikat. Prüfen Sie, ob die Replikate laufen:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Starten Sie das Replikat oder korrigieren Sie seine Adresse, und führen Sie dann `helm upgrade` aus. Um es nicht mehr zu verwenden, setzen Sie `postgresOperator.cnpg.readReplica.enabled: false` oder leeren `externalPostgres.readReplica.host`.
:::

### Sitzungseinstellungen von PostgreSQL

OneUptime fordert von PostgreSQL beim Verbinden `lock_timeout` und `jit=off` an. Ein Connection-Pooler vor PostgreSQL, etwa Ihr eigener PgBouncer, hat sie verworfen, sodass eine Abfrage endlos auf eine Sperre warten kann.

:::tabs
@tab Docker Compose
Verbinden Sie sich mit Ihrem eigenen Client über Ihren Pooler und führen Sie `SHOW lock_timeout; SHOW jit;` aus, um zu sehen, was eine Sitzung erhält. Setzen Sie sie für die Datenbank, damit jede Sitzung sie hat, was auch immer der Pooler verwirft:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Oder fügen Sie in der Konfiguration Ihres PgBouncer `options` zu `ignore_startup_parameters` hinzu.
@tab Kubernetes
Der eigene PgBouncer des Charts gibt sie bereits weiter (`pgbouncer.ignoreStartupParameters`), und sein PostgreSQL liefert `lock_timeout` mit. Mit Ihrem eigenen Pooler oder PostgreSQL setzen Sie sie für die Datenbank:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Für ein externes PostgreSQL führen Sie dieselben Anweisungen mit Ihrem eigenen Client aus.
:::

### TLS-Zertifikat von PostgreSQL

OneUptime verbindet sich über TLS mit PostgreSQL, ohne das Zertifikat von PostgreSQL zu prüfen. Die Verbindung ist verschlüsselt, aber wer sich dazwischenschalten kann, kann sich als die Datenbank ausgeben und lesen, was OneUptime ihr sendet. Sobald es das Zertifikat prüft, verbindet sich OneUptime nur, wenn die CA, die Sie angeben, oder ohne Angabe eine öffentliche CA es für den Host signiert hat, mit dem es sich verbindet.

:::tabs
@tab Docker Compose
Sehen Sie nach, was `config.env` verlangt:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Setzen Sie `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, legen Sie die CA, die das Zertifikat von PostgreSQL signiert hat, in `DATABASE_SSL_CA` ab, sofern es keine öffentliche CA war, und führen Sie `npm start` aus. Besteht das Zertifikat die Prüfung nicht, verbindet sich OneUptime nicht, und das Log der App sagt, warum:

```bash
npm run logs --services=app | grep "TLS verification of PostgreSQL"
```
@tab Kubernetes
Sehen Sie nach, was die App aus Ihren Werten erhält:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Setzen Sie `externalPostgres.ssl.verify: true`, mit der CA, die das Zertifikat von PostgreSQL signiert hat, in `externalPostgres.ssl.ca`, sofern es keine öffentliche CA war, und führen Sie `helm upgrade` aus. Besteht das Zertifikat die Prüfung nicht, verbindet sich OneUptime nicht, und die App und der migrate-Job protokollieren, warum:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS verification of PostgreSQL"
```
:::

## Zustand von Valkey

### Verdrängungsrichtlinie von Valkey

Valkey verwirft Schlüssel, um Platz zu schaffen, wenn seine `maxmemory-policy` nicht `noeviction` ist. Die Warteschlangen der Hintergrundjobs und ihre Sperren liegen in Valkey, daher kann es einen Job oder eine Sperre wortlos verwerfen.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

Das eigene Valkey von OneUptime startet mit `noeviction`. Bei Ihrem eigenen setzen Sie `maxmemory-policy noeviction` in seiner Konfiguration.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

Das Valkey des Charts startet mit `noeviction`: Behalten Sie das bei, wenn Sie `valkey.commonConfiguration` setzen. Bei Ihrem eigenen oder einem verwalteten Valkey setzen Sie dort `maxmemory-policy noeviction`.
:::

### Arbeitsspeicher von Valkey

Valkey is close to its `maxmemory`, or has none. Once full it refuses writes: background jobs cannot be queued, and telemetry is refused.

OneUptime Health judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 70% of `maxmemory` it is worth a look: Capacity says it is near its limit and emails the master admins. From 85% it is something to fix: OneUptime refuses telemetry there (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, which is something to fix from its own line when you set it lower), the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once Valkey is back under 70%. A Valkey with no `maxmemory` is worth a look too: it grows until its server runs out of memory, and is then killed.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Erhöhen Sie `VALKEY_MAX_MEMORY` in `config.env` (`2gb`, wenn leer) und führen Sie dann `npm start` aus. Wachsen die Warteschlangen weiter, sind die Worker im Rückstand: siehe [Wenn kein Server die Warteschlangen abarbeitet](/docs/self-hosted/architecture#wenn-kein-server-die-warteschlangen-abarbeitet).
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Erhöhen Sie `valkey.master.resources.limits.memory` (`maxmemory` von Valkey ist ein Anteil davon), oder setzen Sie `valkey.maxmemory`. Um die Warteschlangen vom Cache zu trennen, setzen Sie `valkey.queue.enabled: true`. Führen Sie dann `helm upgrade` aus.
:::

### Von Valkey verdrängte Schlüssel

Valkey hat Schlüssel verworfen, um Platz zu schaffen, und mit ihnen Hintergrundjobs, Zähler von Ratenbegrenzungen oder Sperren. Das passiert, wenn die Verdrängungsrichtlinie nicht `noeviction` ist und der Arbeitsspeicher voll ist. Beheben Sie beides, wie in [Verdrängungsrichtlinie von Valkey](#verdrängungsrichtlinie-von-valkey) und [Arbeitsspeicher von Valkey](#arbeitsspeicher-von-valkey).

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

### Von Valkey abgelehnte Verbindungen

Valkey hat Verbindungen abgelehnt, weil es `maxclients` erreicht hat. Jede Verbindung einer App, eines Workers und einer Sonde zählt.

As with evicted keys, OneUptime Health tells you how many it refused in the last 30 minutes, and the finding goes away half an hour after the last one. From 100 in that time it is something to fix.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Betreiben Sie weniger `app`- und `worker`-Container, oder erhöhen Sie `maxclients` in der Konfiguration Ihres eigenen Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Senken Sie die Höchstzahl der Replikate, auf die App, Worker und Telemetrie-Writer skalieren, oder erhöhen Sie `maxclients` mit `valkey.commonConfiguration`, und führen Sie dann `helm upgrade` aus.
:::

### Persistenz von Valkey

Valkey konnte nicht auf seinen Datenträger schreiben. Bis es das kann, lehnt es möglicherweise jeden Schreibvorgang mit einem Fehler `MISCONF` ab. Die üblichen Ursachen: ein voller Datenträger, ein Volume, auf das es nicht schreiben kann, oder ein Host, der es keinen Fork ausführen lässt.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs --services=valkey
df -h
```

Geben Sie Platz auf dem Server frei. Sagt das Log, dass der Fork fehlgeschlagen ist, setzen Sie auf dem Host mit `sysctl` `vm.overcommit_memory = 1`. Führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

Ein volles Volume: Erhöhen Sie `valkey.master.persistence.size` und führen Sie dann `helm upgrade` aus.
:::

### Valkey restarted

The Valkey that holds OneUptime's queues restarted in the last day: its container or pod was restarted, killed for its memory or moved to another node, or its server rebooted. By default Valkey keeps nothing on disk, so it comes back empty, and every job that waited in it is lost: notifications not yet sent, such as the emails, SMS and calls for an incident just opened, workflow runs, retries waiting their turn, and monitor results and telemetry not yet processed. Scheduled jobs are not lost: each OneUptime server adds them again when Valkey is back.

The finding says when Valkey restarted, for a day after. When Valkey keeps an append-only file, it says the queued jobs were kept. When Valkey loses what it held while OneUptime runs, OneUptime also records which queues held jobs and how many, and the telemetry lost finding and the Downtime and lost telemetry card name them.

Keeping the jobs has a cost: Valkey writes every change to disk, in an append-only file synced every second, which takes disk space and adds a little latency on a slow disk. On Kubernetes its memory limit is also set lower, to leave room for rewriting the file.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs --services=valkey
```

To keep the queued jobs across a restart, set `VALKEY_APPEND_ONLY=yes` in `config.env`, then run `npm start`. Valkey restarts once to turn it on, and that restart does not keep what it held.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

To keep the queued jobs across a restart, run the queues on a Valkey of their own kept on disk (`valkey.queue.enabled: true`), or set `valkey.master.persistence.enabled: true`, on a fast disk, then run `helm upgrade`. Kubernetes does not let an upgrade add a volume to the Valkey StatefulSet, so before that delete the StatefulSet and leave its pod running: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## Zustand von ClickHouse

### Gegendruck bei Einfügungen in ClickHouse

ClickHouse weist Einfügungen ab, daher hält OneUptime Telemetrie zurück, und seine Worker warten. Die üblichen Ursachen: Sein Datenträger ist fast voll, die Merges sind im Rückstand ([Aktive Parts von ClickHouse](#aktive-parts-von-clickhouse)), oder zu viele Einfügungen laufen gleichzeitig.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```

Geben Sie Speicherplatz frei, senken Sie dann `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` in `config.env`, damit weniger Einfügungen gleichzeitig laufen, und führen Sie `npm start` aus.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Erhöhen Sie `clickhouse.persistence.size`, wenn der Datenträger fast voll ist, und senken Sie `app.telemetryFanInMaxConcurrentInserts` (und mit `worker.enabled` `worker.telemetryFanInMaxConcurrentInserts`), damit weniger Einfügungen gleichzeitig laufen. Führen Sie dann `helm upgrade` aus.
:::

Auf der Seite **ClickHouse** unter „OneUptime-Zustand“ zeigt **ClickHouse-Kapazität** die Datenträger und was jede Tabelle enthält, und **Mutationen und Merges** zeigt die laufenden Merges und die Einstellungen, die Einfügungen und Merges begrenzen.

### Mutationen von ClickHouse

ClickHouse konnte Mutationen nicht ausführen: die Anweisungen `ALTER TABLE ... DELETE` und `UPDATE`, die Aufbewahrung und Bereinigung verwenden. Eine fehlgeschlagene Mutation wird wiederholt und hält die nachfolgenden Mutationen auf ihrer Tabelle auf.

Die Seite **ClickHouse** unter „OneUptime-Zustand“ listet sie im Abschnitt **Mutationen und Merges** auf, in jeder Edition: jede Mutation, die ClickHouse nicht abgeschlossen hat, warum jede fehlgeschlagen ist, und die Anweisung, die sie abbricht. Beheben Sie, woran sie gescheitert ist, oft ein voller Datenträger. Um eine abzubrechen, die nicht gelingen kann, führen Sie ihre Anweisung wie unten mit `clickhouse-client` aus.

:::tabs
@tab Docker Compose
Listen Sie die fehlgeschlagenen Mutationen auf, jeweils mit dem Grund:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Beheben Sie, was `latest_fail_reason` nennt, oft einen vollen Datenträger. Um eine Mutation zu beenden, die nicht gelingen kann, setzen Sie die Anweisung, die die Seite zeigt, zwischen die Anführungszeichen:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Listen Sie die fehlgeschlagenen Mutationen auf, jeweils mit dem Grund:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Beheben Sie, was `latest_fail_reason` nennt, oft einen vollen Datenträger. Um eine Mutation zu beenden, die nicht gelingen kann, setzen Sie die Anweisung, die die Seite zeigt, zwischen die Anführungszeichen:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Aktive Parts von ClickHouse

Jede Einfügung schreibt einen Part, und ClickHouse führt Parts im Hintergrund zusammen. Eine Partition mit zu vielen aktiven Parts bedeutet, dass die Merges im Rückstand sind; bei 300 weist ClickHouse Einfügungen in sie ab. Die üblichen Ursachen: viele kleine Einfügungen oder ein ClickHouse, dem für seine Merges CPU oder Datenträgergeschwindigkeit fehlt.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime bündelt Einfügungen von Telemetrie bereits. Machen Sie die Bündel größer und seltener: Erhöhen Sie `TELEMETRY_FANIN_MAX_WAIT_MS` und senken Sie `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` in `config.env`, und führen Sie dann `npm start` aus. Geben Sie dem Server mehr CPU, wenn die Merges weiterhin zurückfallen.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime bündelt Einfügungen von Telemetrie bereits. Machen Sie die Bündel größer und seltener: Erhöhen Sie `app.telemetryFanInMaxWaitMs` und senken Sie `app.telemetryFanInMaxConcurrentInserts` (dieselben unter `worker` mit `worker.enabled`). Geben Sie ClickHouse mit `clickhouse.resources` mehr CPU. Führen Sie dann `helm upgrade` aus.
:::

### Datenträger von ClickHouse

Der Datenträger von ClickHouse füllt sich. Wenn er voll ist, speichert ClickHouse keine Telemetrie mehr.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Geben Sie dem Datenträger des Servers mehr Platz, oder lassen Sie OneUptime weniger aufbewahren: Schalten Sie im Abschnitt **ClickHouse-Kapazitätsrichtlinie** auf der Seite **ClickHouse** unter „OneUptime-Zustand“ die automatische Bereinigung ein, und verkürzen Sie die Aufbewahrung der Projekte, die am meisten senden.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Erhöhen Sie `clickhouse.persistence.size` und führen Sie `helm upgrade` aus: Das Chart vergrößert das Volume an Ort und Stelle, wenn seine Storage-Klasse das erlaubt. Oder schalten Sie im Abschnitt **ClickHouse-Kapazitätsrichtlinie** auf der Seite **ClickHouse** unter „OneUptime-Zustand“ die automatische Bereinigung ein.
:::

Ein Datenträger, der laut Prognose bald voll ist, hat dieselbe Lösung: [Wann er voll ist](/docs/self-hosted/clickhouse-disk#wann-er-voll-ist) sagt, wie OneUptime das vorhersagt.

### Schema von ClickHouse

Jedes Upgrade gleicht die Tabellen von ClickHouse mit den Modellen des Releases ab. Der Abgleich fügt nur hinzu: Eine Spalte, deren Typ vom Modell abweicht, bleibt, wie sie ist, und eine materialisierte View, die er nicht anlegen kann, wird ausgelassen, sodass die Telemetrie, die diese View füllt, nicht mehr gefüllt wird. Die Seite **Migrationen** unter „OneUptime-Zustand“ listet auf, was der letzte Abgleich nicht tun konnte. Eine Datenmigration des Releases kann es noch ändern. Steht keine mehr aus, eröffnen Sie ein Issue auf dem GitHub von OneUptime mit dem, was diese Seite auflistet: Eine Spalte zu ändern oder eine View neu aufzubauen, ist Aufgabe einer Datenmigration.

:::tabs
@tab Docker Compose
OneUptime gleicht das Schema beim Start ab. Lesen Sie, was der Abgleich protokolliert hat, und den Typ der Spalte in ClickHouse:

```bash
npm run logs --services=app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Der migrate-Job des Charts gleicht das Schema ab, einmal bei jedem `helm upgrade`. Lesen Sie, was der Abgleich protokolliert hat, und den Typ der Spalte in ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Mit `migrate.enabled: false` gleichen die App-Pods es beim Start ab: Lesen Sie stattdessen `kubectl logs deploy/my-oneuptime-app --tail=2000`.
:::

### Nicht gespeicherte Einträge des Audit-Protokolls

Ein Worker speichert jeden Eintrag des Audit-Protokolls in ClickHouse und versucht es etwa einen Tag lang erneut, wenn ClickHouse ihn abweist. Der Befund sagt, wie viele Einträge mindestens noch nicht gespeichert sind: Die Warteschlange des Audit-Protokolls behält die Jobs, die sie enthalten, die letzten 10.000 Jobs, bis ein Master-Admin sie wiederholt oder verwirft, und die Einträge sind nirgendwo sonst gespeichert. Finden Sie zuerst heraus, warum ClickHouse Einfügungen abweist, etwa wegen eines Datenträgers ohne Platz: siehe [Wenn ClickHouse Telemetrie abweist](/docs/self-hosted/clickhouse-disk#wenn-clickhouse-telemetrie-abweist). Sobald es sie annimmt, wählen Sie unter diesem Befund auf der ersten Seite von **OneUptime-Zustand** im Admin-Dashboard **Wiederholen**. **Verwerfen** entfernt sie endgültig. Siehe [Wenn Einträge des Audit-Protokolls nicht gespeichert werden konnten](/docs/self-hosted/architecture#wenn-einträge-des-audit-protokolls-nicht-gespeichert-werden-konnten).

:::tabs
@tab Docker Compose
`npm run doctor` sagt, wie viele Einträge nicht gespeichert sind, bis sie gespeichert oder verworfen sind:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` sagt, wie viele Einträge nicht gespeichert sind, bis sie gespeichert oder verworfen sind:

```bash
helm test my-oneuptime --logs
```
:::

## Telemetrie und Uhren

### Abgewiesene Telemetrie

OneUptime weist Telemetrie ab, mit der es nicht Schritt halten kann, und fordert die Absender auf, es später erneut zu versuchen. Es weist die Telemetrie aller Projekte ab, solange sein Warteschlangen-Valkey mehr als `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` seines Arbeitsspeichers belegt, und eine Art Telemetrie eines Projekts, solange mehr als `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` Batches davon warten. Monitore prüfen in beiden Fällen weiter.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs --services=app
```

Für alle Projekte: Geben Sie Valkey mit `VALKEY_MAX_MEMORY` in `config.env` mehr Arbeitsspeicher, und finden Sie dann heraus, warum die Warteschlange so viel enthält: Worker im Rückstand oder ein ClickHouse, das abweist, was sie speichern. Für ein Projekt: Setzen Sie seine Budgets auf seiner Seite **Ingestion-Budgets**, oder erhöhen Sie `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` in `config.env`. Führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

Für alle Projekte: Erhöhen Sie `valkey.master.resources.limits.memory` (`valkey.queue.master.resources.limits.memory` für ein eigenes Warteschlangen-Valkey), und finden Sie dann heraus, warum die Warteschlange so viel enthält: Worker im Rückstand oder ein ClickHouse, das abweist, was sie speichern. Für ein Projekt: Setzen Sie seine Budgets auf seiner Seite **Ingestion-Budgets**, oder erhöhen Sie `telemetry.projectQueueLimit`. Führen Sie dann `helm upgrade` aus.
:::

### Uhren stimmen nicht überein

Die Uhr der App von OneUptime und die Uhr eines Datenspeichers weichen voneinander ab. OneUptime vergleicht die Zeiten, die beide schreiben, daher können Monitore und Sonden verspätet oder offline erscheinen, und Diagrammen können Daten fehlen. Schalten Sie die Zeitsynchronisierung mit chrony oder systemd-timesyncd überall dort ein, wo eine Uhr falsch geht.

:::tabs
@tab Docker Compose
Container verwenden die Uhr des Hosts. Prüfen Sie sie auf dem Server und auf dem Host des Datenspeichers, wenn er anderswo läuft:

```bash
timedatectl status
```

`System clock synchronized: no`: Schalten Sie die Zeitsynchronisierung ein, zum Beispiel mit `sudo timedatectl set-ntp true`.
@tab Kubernetes
Pods verwenden die Uhr ihres Knotens. Vergleichen Sie die der App und jedes Datenspeichers mit Ihrer:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- date -u
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Schalten Sie die Zeitsynchronisierung auf jedem Knoten ein, dessen Uhr falsch geht, und auf dem Host des Datenspeichers, wenn er außerhalb des Clusters läuft.
:::

## Sonden

### Sonden-Batching

Eine Sonde betreibt viele Überwachungs-Worker, die jeweils nur wenige Monitore auf einmal abrufen, daher fragt sie PostgreSQL viel öfter nach Arbeit als nötig. Weniger Worker, die jeweils mehr Monitore abrufen, prüfen ebenso viele mit weniger Abfragen.

:::tabs
@tab Docker Compose
`config.env` setzt die beiden Sonden, die OneUptime betreibt: Erhöhen Sie `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (zum Beispiel auf `50`) und senken Sie `GLOBAL_PROBE_1_MONITORING_WORKERS`, und dasselbe für `GLOBAL_PROBE_2_`. Führen Sie dann `npm start` aus. Eine Sonde, die Sie selbst betreiben, nimmt `PROBE_MONITOR_FETCH_LIMIT` und `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Erhöhen Sie `probes.<name>.monitorFetchLimit` (zum Beispiel auf `50`) und senken Sie `probes.<name>.monitoringWorkers` in Ihren Helm-Werten, und führen Sie dann `helm upgrade` aus. Eine Sonde, die Sie selbst betreiben, nimmt `PROBE_MONITOR_FETCH_LIMIT` und `PROBE_MONITORING_WORKERS`.
:::

### ICMP-Pings der Sonde

Die Sonde kann keine nativen ICMP-Pings senden, daher weichen Ping-Monitore aus oder schlagen fehl. Eine Sonde braucht die Capability `NET_RAW` oder einen `net.ipv4.ping_group_range`, der ihren Benutzer einschließt.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```

Die Sonden `probe-1` und `probe-2` von OneUptime erhalten `NET_RAW`. Bei einer Sonde, die Sie selbst betreiben, fügen Sie ihrem `docker run` `--cap-add NET_RAW` hinzu oder ihrem Compose-Service `cap_add: [NET_RAW]`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Das Chart gibt seinen Sonden `NET_RAW`. Eine Stufe oder Richtlinie der Pod Security Admission, die es entfernt, verhindert, dass Pings funktionieren: Erlauben Sie es für die Pods der Sonde, oder setzen Sie den Sysctl `net.ipv4.ping_group_range` in ihrem Pod-Sicherheitskontext auf `0 2147483647`.
:::

### Synthetischer Browser der Sonde

Die Sonde kann synthetische Browser-Prüfungen nicht zuverlässig ausführen: Chromium fehlt, oder `/dev/shm` ist zu klein dafür.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
sh Scripts/Install/WithConfig.sh docker compose exec probe-1 df -h /dev/shm
```

Das Sonden-Image von OneUptime enthält Chromium. Geben Sie der Sonde mindestens 512 MiB gemeinsamen Speicher: `GLOBAL_PROBE_1_SHM_SIZE` (oder `GLOBAL_PROBE_2_SHM_SIZE`) in `config.env`, `512m`, wenn leer. Führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-probe-one -- df -h /dev/shm
```

Das Chart bindet ein speichergestütztes `/dev/shm` von `probes.<name>.syntheticMonitorSharedMemorySizeLimit` ein, `512Mi`, wenn leer: Erhöhen Sie es, wenn den Prüfungen der gemeinsame Speicher ausgeht, und führen Sie dann `helm upgrade` aus. Verwenden Sie das Sonden-Image, das OneUptime ausliefert und das Chromium enthält.
:::

### Zustand der Sondenreplikate

Kopien einer Sonde haben Probleme, daher werden ihre Monitore verspätet oder gar nicht geprüft. Jede Art von Problem ist ein eigener Befund: Er nennt die Kopien nach Hostname und die eine Einstellung für diese Art. Im Abschnitt **Sondenreplikate** auf der Seite **Globale Sonden** unter „OneUptime-Zustand“ ist jede Kopie jeder verbundenen Sonde aufgelistet, mit ihrem Hostnamen, ihrer Version, wann sie sich zuletzt gemeldet hat und was mit ihr nicht stimmt.

- **Verworfene Ergebnisse**: Die Sonde konnte Prüfergebnisse nicht an OneUptime übergeben. OneUptime startete neu oder war nicht erreichbar, oder es antwortete „ausgelastet“, während seine Warteschlange voll war, und das Log der Sonde sagt, was davon zutraf. Keine Einstellung der Sonde bringt sie zurück: Beheben Sie das und starten Sie dann die Sonde neu, da die Zählung ab ihrem Start läuft.
- **Synthetische Prüfungen warten**: Die Sonde hat mehr synthetische Prüfungen, als sie gleichzeitig ausführt. Lassen Sie sie mehr ausführen, und geben Sie ihr den Speicher dafür: bis zu 1,5 GiB je Prüfung.
- **Geräteabfragen warten**: Die Sonde fragt so viele Netzwerkgeräte gleichzeitig ab, wie sie darf. Lassen Sie sie mehr abfragen, und geben Sie ihr die passende CPU.
- **Zu wenig CPU**: Die Sonde bleibt stehen, daher können ihre Prüfungen in eine Zeitüberschreitung laufen und ihre Monitore ausgefallen erscheinen. Geben Sie ihr mehr CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
docker stats --no-stream
```

Setzen Sie diese in `config.env` für `probe-1`, oder dieselben mit `GLOBAL_PROBE_2_` für `probe-2`, und führen Sie dann `npm start` aus:

- Synthetische Prüfungen warten: Erhöhen Sie `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Sobald es gesetzt ist, setzt `npm start` der Sonde kein Speicherlimit, daher braucht der Server den Arbeitsspeicher.
- Geräteabfragen warten: Erhöhen Sie `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- Zu wenig CPU: Die Sonden haben keine CPU-Einstellung. Geben Sie dem Server mehr CPU, oder senken Sie `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Setzen Sie diese in Ihren Helm-Werten und führen Sie dann `helm upgrade` aus:

- Synthetische Prüfungen warten: Erhöhen Sie `probes.<name>.syntheticMonitorMaxConcurrency` und passend dazu `probes.<name>.resources.limits.memory`, etwa 1,5 GiB für jede. Die Sonde führt so viele gleichzeitig aus, wie in ihr Speicherlimit passen, bis zu 4: Solange das Limit sie auf weniger beschränkt, erhöhen Sie das Limit.
- Geräteabfragen warten: Erhöhen Sie `probes.<name>.networkDevicePollConcurrency`.
- Zu wenig CPU: Erhöhen Sie `probes.<name>.resources.requests.cpu` und, falls sie eines hat, ihr CPU-Limit mit.
:::

Eine Sonde, die Sie selbst betreiben, nimmt `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` und `PROBE_MONITORING_WORKERS`.

### Uhr der Sonde

Die Uhr einer globalen Sonde wich bei ihrer Rückmeldung um mehr als 30 Sekunden von der von OneUptime ab, um den Betrag, den der Befund nennt. Einmalcodes, die sie für Monitore erzeugt, die sich damit anmelden, können fehlschlagen, und die Zeiten, die sie ihren Prüfungen aufprägt, weichen um ebenso viel ab. Ab fünf Minuten ist es ein Befund zum Beheben. Schalten Sie die Zeitsynchronisierung mit chrony oder systemd-timesyncd dort ein, wo die Sonde läuft.

:::tabs
@tab Docker Compose
Die Sonden `probe-1` und `probe-2` von OneUptime verwenden die Uhr des Servers. Prüfen Sie sie:

```bash
timedatectl status
```

`System clock synchronized: no`: Schalten Sie die Zeitsynchronisierung ein, zum Beispiel mit `sudo timedatectl set-ntp true`.
@tab Kubernetes
Die Pods einer Sonde verwenden die Uhr ihres Knotens. Vergleichen Sie die der Sonde mit der der App:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- date -u
kubectl exec deploy/my-oneuptime-app -- date -u
```

Schalten Sie die Zeitsynchronisierung auf dem Knoten ein, dessen Uhr falsch geht.
:::

### Internetzugang der Sonde

Eine globale Sonde hat das Internet erreicht und dann den Zugang verloren. Beim Start und alle zehn Minuten fragt sie bekannte Websites über HTTPS an, mit ihren eigenen Proxy-Einstellungen, und seit dem Zeitpunkt, den der Befund nennt, hat sie keine davon erreicht. Bis sie sie wieder erreicht, hält sie die Ergebnisse ihrer fehlgeschlagenen Prüfungen öffentlicher Adressen zurück, sodass deren Monitore ihren Status behalten, statt jeweils einen Vorfall zu eröffnen, und sie meldet weiterhin ihre Prüfungen privater Adressen. Ein Lauf von **Monitor testen** wird nie zurückgehalten. Stellen Sie den Weg der Sonde ins Internet wieder her: ihre Firewall-Regeln, ihren Proxy (`HTTP_PROXY`, `HTTPS_PROXY`), ihren DNS-Resolver und ihr NAT-Gateway. Eine Sonde, die die Websites seit ihrem Start nicht erreicht hat, gilt als Sonde ohne Internetzugang und meldet ihre fehlgeschlagenen Prüfungen wie zuvor. Eine Sonde, die Sie selbst betreiben, meldet sie alle mit `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Das Log der Sonde sagt, wann sie ihren Zugang verloren hat, warum, und wann sie das Internet wieder erreicht hat:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### Übereinstimmung der Sonden

Eine globale Sonde hat in den letzten 10 Minuten die meisten ihrer Prüfungen von Monitoren nicht bestanden, die andere Sonden als erreichbar sahen, daher liegt der Fehler eher auf dem Weg von dieser Sonde zu diesen Monitoren als bei den Monitoren. Gezählt werden nur Monitore, die zwei oder mehr Sonden prüfen. Vergleichen Sie, was diese Sonde erreichen kann, mit dem, was die anderen Sonden erreichen: ihre Firewall-Regeln, ihren Proxy, ihren DNS-Resolver und ihre Routen zu den Adressen dieser Monitore. Das Log der Sonde sagt, warum jede Prüfung fehlgeschlagen ist:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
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
npm run logs --services=probe-1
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

## Adresse und Zertifikate

**Network & domains**, under **OneUptime Health** in the Admin Dashboard, shows on one page what this section checks, with the fix of each thing that fails: your address opened the way visitors open it (its name, the host name and HTTPS it reaches OneUptime with, WebSockets, requests of 50 MB, OTLP over gRPC, HSTS and the certificate people get), how OneUptime tells visitors' addresses apart, every project's custom domains and why their certificates fail to renew, and each service outside the server that its settings use, reached directly or through your outbound proxy. It asks only the hosts your settings name. Opening the page shows what the checks last found, and runs them when none ran in the last day; **Run again** runs them now. **Copy for support** copies all of it, and the Support Bundle carries the same in `networkAndDomains`.

### Geteilte Besucheradresse

Mehrere Personen haben sich von einer privaten Netzwerkadresse aus angemeldet. OneUptime zählt einen Besucher nach seiner Adresse und zählt sie daher als einen: Die fehlgeschlagenen Anmeldungen einer Person können die anderen aussperren. Meist steht etwas vor OneUptime, das ihm jeden Besucher mit seiner eigenen Adresse statt der des Besuchers übergibt. Es muss sich nichts ändern, wenn diese Personen einen Computer oder ein VPN teilen.

Ein eigener Proxy kann die Adresse jedes Besuchers weitergeben, aber OneUptime kann ihm nur vertrauen, solange der Proxy der einzige Zugang ist: Wer OneUptime am Proxy vorbei erreicht, bestimmt, welche Adresse OneUptime sieht. Machen Sie den Proxy also zuerst zum einzigen Zugang, und zählen Sie ihn dann.

:::tabs
@tab Docker Compose
Ohne eigenen Proxy ist es Docker: Es übergibt OneUptime jeden, der über IPv6 kommt, unter einer einzigen Adresse. Schalten Sie IPv6 für das Netzwerk von OneUptime ein, wie [Besucheradressen](/docs/installation/docker-compose#besucheradressen) zeigt.

Hinter einem eigenen Proxy auf diesem Server veröffentlichen Sie die Ports von OneUptime nur auf der Loopback-Adresse, damit Besucher es allein über den Proxy erreichen. Zählen Sie dann den Proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` counts your proxy and OneUptime's ingress: add one for each further proxy that appends to `X-Forwarded-For`, such as a CDN. Then run `npm start`. With the proxy on another machine, let only the proxy reach ports 80 and 443, with your firewall. [Use your own reverse proxy](/docs/installation/docker-compose#einen-eigenen-reverse-proxy-verwenden) has each step. A load balancer that ends each connection itself, such as DigitalOcean's or Hetzner's, adds no `X-Forwarded-For`: have it send the PROXY protocol, and set `INGRESS_PROXY_PROTOCOL=true` with its addresses in `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, as [Behind a load balancer that sends the PROXY protocol](/docs/installation/docker-compose#behind-a-load-balancer-that-sends-the-proxy-protocol) shows.
@tab Kubernetes
Ist der Gateway-Service des Charts ein `LoadBalancer` oder `NodePort`, erhalten Sie die Adresse jedes Besuchers auf dem Weg zum Gateway. Setzen Sie dies in Ihren Helm-Werten und führen Sie dann `helm upgrade` aus:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Hinter Ihrem eigenen Ingress-Controller (`ingress.enabled`) setzen Sie stattdessen `externalTrafficPolicy: Local` am eigenen Service des Controllers. Das Chart macht den Service des Gateways intern, damit der Controller der einzige Zugang ist, und setzt `trustedProxyHops` für die Klasse des Controllers.

A load balancer that ends the connection itself, such as an AWS Classic Load Balancer, shows its own address whatever the policy: have it send the PROXY protocol, and set `nginx.proxyProtocol.enabled: true` with its addresses in `nginx.proxyProtocol.trustedAddresses`, as [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) in the chart's guide shows; or put an ingress controller that reads the PROXY protocol in front, and bring people in through the chart's Ingress. Do not raise `trustedProxyHops` to make up for a shared address: past the proxies a visitor really passes through, it reads an entry the visitor writes.
:::

### Live-Aktualisierungen

Pages update on their own through a connection to `/realtime/socket`. A proxy in front of OneUptime that does not pass the `Upgrade` and `Connection` headers on stops WebSockets; one that closes connections that stay open cuts them; one that spreads a page's long-polling requests across App servers breaks the fallback. When none of a whole day's connections had a WebSocket, OneUptime says a proxy in front of it blocks WebSockets, with the fix for the proxy [the address check](#the-proxy-in-front-of-oneuptime) last named; one WebSocket connection clears it.

:::tabs
@tab Docker Compose
Ihr Proxy muss die Header `Upgrade` und `Connection` für `/realtime/socket` weiterleiten und Verbindungen länger als eine Minute offen halten. [Den Proxy konfigurieren](/docs/installation/docker-compose#den-proxy-konfigurieren) enthält die Einstellungen für Caddy, NGINX und Traefik.
@tab Kubernetes
Das Gateway von OneUptime leitet WebSockets weiter. Hinter Ihrem eigenen Ingress-Controller erhöhen Sie dessen Lese- und Sende-Timeouts auf über eine Minute und lassen ihn WebSockets weiterleiten: siehe [Live-Aktualisierungen erreichen den Browser nicht](/docs/installation/kubernetes#live-aktualisierungen-erreichen-den-browser-nicht).
:::

### The proxy in front of OneUptime

`npm run doctor` and `diagnose.sh` have OneUptime open the address people open, through whatever stands in front of it, the way browsers and exporters do. Each thing that does not get through is a finding, with the line to change in the proxy that answered:

- **The host name.** OneUptime tells its own address, status pages and custom domains apart by the `Host` header, so the proxy must pass on the one the browser sent. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** A proxy that ends TLS must send `X-Forwarded-Proto: https`, or OneUptime writes `http://` links and does not keep sign-in cookies on HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Live updates open a WebSocket on `/realtime/`. Without one, pages fall back to long-polling, which is slower and needs each page's requests to reach the same App server. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` and `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, under **Network**.
- **Requests of 50 MB.** OneUptime takes requests of up to 50 MB: attachments, probes' screenshots, telemetry batches. Nginx refuses more than 1 MB unless told otherwise: `client_max_body_size 50M;`. ingress-nginx: the annotation `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP over gRPC.** Nothing to change unless exporters send OTLP over gRPC to this address. Then the proxy must speak HTTP/2 and pass `/opentelemetry.proto.collector.` on to port 4317, as [Through your own proxy](/docs/installation/docker-compose#through-your-own-proxy) shows.

OneUptime tells the proxy by its answers: its `Server` and `Via` headers, and its error pages. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare, and AWS's and Google Cloud's load balancers each get their own line; any other gets the lines of the usual ones. The check sends about 55 MB through the proxy, of which OneUptime keeps nothing. A `HOST` of the server's own, such as `localhost`, is not checked.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Change the line a finding names in your proxy, reload the proxy, then run `npm run doctor` again. [Configure the proxy](/docs/installation/docker-compose#den-proxy-konfigurieren) has configurations for Caddy and Nginx that let everything through. Without a proxy of your own, OneUptime's ingress answers, and lets everything through.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` runs the check from an app pod, through whatever fronts the release: [Check your installation](/docs/installation/kubernetes#ihre-installation-prüfen) says how to get it. The chart's gateway lets everything through, and so does an ingress controller of the `nginx` class (`ingress.enabled`), with the annotations the chart sets on its Ingress. For another class, add what its controller needs to `ingress.annotations` in your Helm values, then run `helm upgrade` and `diagnose.sh` again. A load balancer or CDN in front of the cluster is set up in its own console.
:::

### TLS-Zertifikat

Das Zertifikat für eine der Domains von OneUptime ist abgelaufen, daher lehnen Browser es ab. OneUptime erneuert die Zertifikate, die es von Let's Encrypt erhalten hat, selbst; wenn die Erneuerung fehlschlägt, sind die üblichen Ursachen ein DNS-Eintrag, der nicht mehr auf den Server zeigt, oder die Ports 80 und 443, die Let's Encrypt nicht erreichen kann.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Richten Sie den DNS-Eintrag der Domain auf den Server, öffnen Sie die Ports 80 und 443 zum Internet, und führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Richten Sie den DNS-Eintrag der Domain auf den Load Balancer des Clusters, und lassen Sie Let's Encrypt die Ports 80 und 443 erreichen. Mit cert-manager sagt `kubectl describe certificate`, warum es nicht erneuert wurde.
:::

### Prüfung von TLS-Zertifikaten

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

### Zertifikate benutzerdefinierter Domains

OneUptime bestellt für jede benutzerdefinierte Domain, die Projekte hinzufügen, ein Zertifikat bei Let's Encrypt und erneuert es selbst. Wenn die Bestellungen für eine Domain immer wieder fehlschlagen, nennt der Befund sie, danach geordnet, auf wessen Seite die Ursache liegt:

- Eine Ursache, die nur das Projekt der Domain beheben kann, etwa ihr DNS- oder CAA-Eintrag: Auf diesem Server ändert sich nichts. Der **Status** der Domain auf der Seite **Benutzerdefinierte Domains** ihres Projekts sagt, warum, und OneUptime versucht es weiter.
- Eine Ursache auf der Seite dieses Servers, etwa Port 80, den Let's Encrypt nicht erreichen kann, oder Let's Encrypt, das von hier aus nicht erreichbar ist: Jede Bestellung protokolliert den Grund von Let's Encrypt neben der Domain. Beheben Sie sie, und OneUptime erneuert die Zertifikate selbst.

Ein Zertifikat, das ein Projekt hochgeladen hat, erneuert nur das Projekt selbst: Es lädt das erneuerte auf seiner Seite **Benutzerdefinierte Domains** hoch.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

Lesen Sie auch `npm run logs --services=worker`, wenn die `worker`-Container laufen. Öffnen Sie Port 80 dieses Servers zum Internet, und lassen Sie den Server Let's Encrypt erreichen.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

Lesen Sie mit `worker.enabled` auch `kubectl logs deploy/my-oneuptime-worker`. Lassen Sie Let's Encrypt Port 80 über Ihren Load Balancer oder Ingress erreichen, und die Pods Let's Encrypt.
:::

## Einstellungen, Lizenz und Nachrichten

### Umgebungskonfiguration

Eine Einstellung, die OneUptime beim Start gelesen hat, hat einen Wert, den es nicht verwenden kann, daher ist es auf den Standardwert zurückgefallen. Der Befund nennt jede Einstellung.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Korrigieren Sie den Wert in `config.env`: eine Zahl, wo eine Zahl erwartet wird, `true` oder `false` für einen Schalter. Führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Korrigieren Sie den Wert in Ihren Helm-Werten und führen Sie dann `helm upgrade` aus.
:::

### Startmigration

Bei jedem Start von OneUptime und in jedem migrate-Job auf Kubernetes übernehmen seine Startmigrationen, was die Umgebung festlegt, etwa den LLM-Anbieter aus `GLOBAL_LLM_PROVIDER_*`. Eine, die fehlschlägt, wird übersprungen, damit OneUptime trotzdem startet, und was sie übernehmen sollte, wurde nicht übernommen. Ihr Fehler, auf der Seite **Migrationen** unter „OneUptime-Zustand“ und im Log, nennt, was zu beheben ist, meist eine Einstellung. Der Befund verschwindet, sobald die Migration ohne Fehler läuft.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -A 5 "Startup Migration Failed"
```

Korrigieren Sie die Einstellung in `config.env` und führen Sie dann `npm start` aus: OneUptime führt seine Startmigrationen beim Start aus.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Korrigieren Sie den Wert in Ihren Helm-Werten und führen Sie `helm upgrade` aus, oder starten Sie, wenn sich kein Wert ändert, die App-Pods neu: Jeder führt die Startmigrationen beim Start aus.
:::

### Zwei-Faktor-Authentifizierung für Master-Admins

Ein Master-Admin kann jede Einstellung dieses Servers ändern und jedes Projekt und jeden Benutzer verwalten, daher würde ein gestohlenes Passwort genügen, um den Server zu übernehmen. Der Befund nennt jeden Master-Admin, der sich allein mit einem Passwort anmeldet. Jeder von ihnen schaltet die Zwei-Faktor-Authentifizierung in seinem eigenen Profil im Dashboard ein, wie [Die Zwei-Faktor-Authentifizierung einschalten](/docs/introduction/your-account#die-zwei-faktor-authentifizierung-einschalten) zeigt. Master-Admins, deren Konten über Single Sign-On angelegt wurden, sind ausgenommen: Deren Identitätsanbieter verlangt den zweiten Faktor.

:::tabs
@tab Docker Compose
`npm run doctor` nennt die Master-Admins, die sich noch allein mit einem Passwort anmelden. Führen Sie es erneut aus, sobald sie die Zwei-Faktor-Authentifizierung eingeschaltet haben:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` nennt die Master-Admins, die sich noch allein mit einem Passwort anmelden. Führen Sie es erneut aus, sobald sie die Zwei-Faktor-Authentifizierung eingeschaltet haben:

```bash
helm test my-oneuptime --logs
```
:::

### Enterprise-Lizenz

Die Enterprise-Lizenz ist abgelaufen oder ungültig, daher sind die Funktionen der Enterprise Edition eingeschränkt. Öffnen Sie **Einstellungen > Lizenz** im Admin-Dashboard, um sie anzuzeigen, und erneuern oder ersetzen Sie sie dort. Die Community-Funktionen funktionieren weiter.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### Nachrichtenkanal

Benachrichtigungen über einen der Nachrichtenkanäle des Servers, etwa WhatsApp oder Telegram, schlagen fehl, mit dem Fehler, den der Befund nennt. Prüfen Sie die Zugangsdaten des Kanals auf seiner Seite unter **Einstellungen** im Admin-Dashboard, und senden Sie von dort eine Testnachricht.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### Benutzerdefinierter Kanal

Alarmierungen über einen der benutzerdefinierten Kanäle des Servers sind seit dem Zeitpunkt, den der Befund nennt, nicht mehr durchgekommen. Der **Status** des Kanals unter **Einstellungen > Benutzerdefinierte Kanäle** im Admin-Dashboard sagt, warum: der Status, mit dem sein Dienst geantwortet hat, oder dass der Dienst nicht rechtzeitig geantwortet hat, die Verbindung abgelehnt hat, einen Hostnamen hat, der nicht gefunden wird, oder ein TLS-Zertifikat, das OneUptime ablehnt. Beheben Sie den Dienst und wählen Sie dann dort **Test senden**: Die nächste Alarmierung oder der nächste Test, der durchkommt, hebt den Befund auf. Siehe [Wenn ein Kanal nicht mehr zustellt](/docs/self-hosted/custom-notification-channels#wenn-ein-kanal-nicht-mehr-zustellt).

Um zu sehen, ob OneUptime den Dienst erreicht, fragen Sie vom eigenen Server von OneUptime aus an. Jeder HTTP-Status, auch ein Fehlerstatus, bedeutet, dass es ihn erreicht; andernfalls sagt der Fehler, warum nicht:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
:::

### Slack und Microsoft Teams

Die Einstellungen der Apps für Slack und Microsoft Teams gelten für den ganzen Server: Funktioniert eine nicht mehr, fällt sie in allen Projekten zugleich aus. Jeder Befund sagt, was nicht stimmt, mit der Lösung, und verlinkt die Anleitung seiner App: [Slack](/docs/self-hosted/slack-integration#wenn-oneuptime-zustand-meldet-dass-die-slack-app-nicht-funktioniert) oder [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#wenn-oneuptime-zustand-meldet-dass-die-microsoft-teams-app-nicht-funktioniert). Kopieren Sie die Werte erneut von der Seite Ihrer Slack-App auf api.slack.com oder aus der App-Registrierung im Azure-Portal, und setzen Sie sie dann:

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

Führen Sie dann `npm start` aus.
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

Führen Sie dann `helm upgrade` aus.
:::

### Ausfallbenachrichtigungen erreichen niemanden

Wenn die E-Mail dieses Servers nicht mehr funktioniert, kann OneUptime die Master-Admins nicht per E-Mail benachrichtigen. Es benachrichtigt sie per Push-Benachrichtigung auf jedem Gerät, auf dem sie sich in der OneUptime-App angemeldet haben, oder per SMS an die Nummer, die auf der Karte **Ausfallbenachrichtigungen** unter **Einstellungen > Benachrichtigungen > E-Mails** im Admin-Dashboard angegeben ist. Der Befund sagt, dass keins von beiden jemanden erreichen würde: Kein Master-Admin hat ein Gerät, das per Push-Benachrichtigung erreichbar ist, und es ist keine Nummer für SMS angegeben. Melden Sie sich als Master-Admin in der OneUptime-App an, oder geben Sie auf dieser Karte eine Nummer an, an die eine SMS geschickt wird; sie geht über die eigenen SMS-Einstellungen des Servers. Wählen Sie dann dort **Test senden**: Der Test zeigt, was jeder Weg bewirkt hat. Siehe [Erfahren, wenn E-Mail oder die Sonden ausfallen](/docs/emails/email-providers#erfahren-wenn-e-mail-oder-die-sonden-ausfallen).

:::tabs
@tab Docker Compose
`npm run doctor` meldet das, bis Push-Benachrichtigung oder SMS einen Master-Admin erreichen würden:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` meldet das, bis Push-Benachrichtigung oder SMS einen Master-Admin erreichen würden:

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
npm run logs --services=app | grep "could not be started"
```

Read `npm run logs --services=worker` too when the `worker` containers run.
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
npm run logs --services=app | grep -i "email event"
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

Each finding gives what the doctor found, and its fix. Run the doctor to see each in full:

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

To stop it, set `doctor.schedule.enabled` to `false` in your Helm values and run `helm upgrade`. OneUptime Health stops waiting for its reports 7 days after the last one.
:::

## Prüfungen, die nicht laufen konnten

OneUptime meldet, wenn es nicht lesen konnte, was es prüft, statt es für in Ordnung zu erklären: die Uhren seiner Datenspeicher, ob es Telemetrie abweist, oder ob `ENCRYPTION_SECRET` der Schlüssel ist, mit dem die Datenbank verschlüsselt wurde. Der Grund steht im Log der App, in einer Zeile, die `AdminHealth` nennt. Meist hat ein Datenspeicher nicht geantwortet: Beheben Sie zuerst diesen Befund. Wählen Sie dann **Erneut prüfen**.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## Befunde mit eigener Anleitung

Diese Befunde verlinken auf die Anleitung, die sie behandelt, für Docker Compose und Kubernetes:

| Befund | Anleitung |
| --- | --- |
| Datenbankmigrationen, die fehlgeschlagen sind oder noch laufen, und ein abgebrochenes Upgrade | [Die Migrationen erneut ausführen](/docs/installation/upgrading#die-migrationen-erneut-ausführen) |
| Hintergrundjobs, Warteschlangen-Worker, geplante Jobs und die eigenen Prüfungen von OneUptime | [Wenn kein Server die Warteschlangen abarbeitet](/docs/self-hosted/architecture#wenn-kein-server-die-warteschlangen-abarbeitet) |
| Hintergrundjobs, die immer wieder fehlschlagen | [Wenn Hintergrundjobs immer wieder fehlschlagen](/docs/self-hosted/architecture#wenn-hintergrundjobs-immer-wieder-fehlschlagen) |
| Geplante Jobs, die nicht laufen, immer wieder fehlschlagen oder übersprungen werden | [Wenn ein geplanter Job stehen bleibt oder immer wieder fehlschlägt](/docs/self-hosted/architecture#wenn-ein-geplanter-job-stehen-bleibt-oder-immer-wieder-fehlschlägt) |
| Neustarts von Prozessen, Arbeitsspeicher, Event Loop und fehlende Prozesse | [Wenn ein Prozess immer wieder neu startet](/docs/self-hosted/architecture#wenn-ein-prozess-immer-wieder-neu-startet) |
| Gemischte Versionen, Einstellungen, die sich zwischen Pods unterscheiden, und das Release einer globalen Sonde | [Wenn Teile von OneUptime mit verschiedenen Releases oder Einstellungen laufen](/docs/self-hosted/architecture#wenn-teile-von-oneuptime-mit-verschiedenen-releases-oder-einstellungen-laufen) |
| Globale Runner | [Wenn ein globaler Runner keinen Heartbeat mehr sendet](/docs/runbooks/agents#wenn-ein-globaler-runner-keinen-heartbeat-mehr-sendet) |
| Von ClickHouse abgewiesene Einfügungen, schreibgeschützte Tabellen, Keeper und verteilte Einfügungen | [Wenn ClickHouse Telemetrie abweist](/docs/self-hosted/clickhouse-disk#wenn-clickhouse-telemetrie-abweist) |
| Telemetrie über ihre Aufbewahrung hinaus | [Telemetrie über ihre Aufbewahrung hinaus](/docs/self-hosted/clickhouse-disk#telemetrie-über-ihre-aufbewahrung-hinaus) |
| Datenträger von ClickHouse, der laut Prognose voll wird | [Wann er voll ist](/docs/self-hosted/clickhouse-disk#wann-er-voll-ist) |
| Heartbeat | [OneUptime von außen überwachen](/docs/installation/docker-compose#oneuptime-von-außen-überwachen), auf [Kubernetes](/docs/installation/kubernetes#oneuptime-von-außen-überwachen) |
| Kein Empfang und verlorene Telemetrie | [Wenn OneUptime keine Daten empfängt](/docs/monitor/when-oneuptime-is-not-receiving) |
| Globale Sonden im Rückstand und Arbeitsverteilung an Sonden | [Eine Sonde ist im Rückstand](/docs/probe/custom-probe#eine-sonde-ist-im-rückstand) |
| Adresse und das Zertifikat, das Personen dort erhalten | [HTTPS einschalten](/docs/installation/self-hosting-guide#https-einschalten) |
| DNS und Netzwerk | [Andere ausgehende Verbindungen](/docs/self-hosted/private-network-access#andere-ausgehende-verbindungen) |
| Verschlüsselungsgeheimnis | [Wenn ENCRYPTION_SECRET nicht zur Datenbank passt](/docs/self-hosted/secrets#wenn-encryption_secret-nicht-zur-datenbank-passt), und [ENCRYPTION_SECRET rotieren](/docs/self-hosted/secrets#encryption_secret-rotieren) für das, mit dem OneUptime ausgeliefert wurde |
| Registrierung globaler Sonden | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Cluster-Schlüssel | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Datenspeicher-Passwörter | [Datenspeicher-Passwörter](/docs/self-hosted/secrets#datenspeicher-passwörter) |
| Eingehende E-Mail | [OneUptime konfigurieren](/docs/self-hosted/sendgrid-inbound-email#oneuptime-konfigurieren) |
| Abgewiesene Twilio-Callbacks | [Netzwerkzugriff konfigurieren](/docs/self-hosted/twilio-integration#3-netzwerkzugriff-konfigurieren) |
| Twilio-Callbacks, die diesen Server nicht erreichen | [Callbacks aus einer privaten Installation veröffentlichen](/docs/self-hosted/twilio-integration#callbacks-aus-einer-privaten-installation-veröffentlichen) |
| Helm-Chart, auf Kubernetes | [Wovor das Chart warnt](/docs/installation/kubernetes#wovor-das-chart-warnt) |
| Schreiben von Telemetrie | [Einstellungen mit geändertem Standardwert](/docs/installation/upgrading#einstellungen-mit-geändertem-standardwert) |
| Version, an upgrade in progress, and a database a newer version migrated | [Upgrading](/docs/installation/upgrading), on the standalone quickstart [Update the quickstart](/docs/installation/docker-compose#den-schnellstart-aktualisieren) |
| Datastore versions: older than OneUptime runs on, at their end of life, or newer than OneUptime is tested on | [Datastore versions](/docs/installation/upgrading#versionen-der-datenspeicher) |
