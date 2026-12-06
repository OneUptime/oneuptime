# Santé OneUptime

OneUptime se vérifie lui-même toutes les 5 minutes : ses bases de données, ses tâches en arrière-plan, ses sondes, son adresse et ses réglages. Ce qui demande votre attention est listé en haut de **Santé OneUptime** dans l'Admin Dashboard, du plus grave au moins grave. Sur le serveur, `npm run doctor` avec Docker Compose, et `helm test` et `diagnose.sh` sur Kubernetes, affichent les mêmes constats. Chaque constat renvoie à sa section sur cette page, ou au guide qui le traite en entier.

:::cards
- [Avant de commencer](#avant-de-commencer): Où les constats sont listés, et les commandes qu'utilise cette page.
- [Magasins de données qui ne répondent pas](#magasins-de-données-qui-ne-répondent-pas): PostgreSQL, ClickHouse et Valkey.
- [PostgreSQL health](#santé-de-postgresql): Connections, OneUptime's pool, lock waits, long transactions, table bloat, transaction ID age, the disk and replication slots, the read replica, a pooler and PostgreSQL's TLS certificate.
- [Santé de Valkey](#santé-de-valkey): Sa politique d'éviction, sa mémoire, ses connexions et son enregistrement sur disque.
- [Santé de ClickHouse](#santé-de-clickhouse): Insertions refusées, mutations, parties, son disque et son schéma.
- [Télémétrie et horloges](#télémétrie-et-horloges): Télémétrie refusée, et horloges en désaccord.
- [Sondes](#sondes): Regroupement par lots, pings, navigateur synthétique et réplicas.
- [Adresse et certificats](#adresse-et-certificats): Adresses des visiteurs, mises à jour en direct, TLS et certificats des domaines personnalisés.
- [Réglages, licence et messagerie](#réglages-licence-et-messagerie): Variables d'environnement, migrations de démarrage, authentification à deux facteurs des administrateurs principaux, licence Enterprise, canaux de messagerie et canaux personnalisés, et Slack et Microsoft Teams.
- [Vérifications qui n'ont pas pu s'exécuter](#vérifications-qui-nont-pas-pu-sexécuter): Quand OneUptime n'a pas pu lire ce qu'il vérifie.
- [Constats qui ont leur propre guide](#constats-qui-ont-leur-propre-guide): Migrations et mises à niveau, tâches en arrière-plan et planifiées, processus et versions, insertions refusées et rétention de ClickHouse, secrets, heartbeat, réseau, callbacks de Twilio et mises à jour.
:::

## Avant de commencer

Les commandes pour Docker Compose s'exécutent sur le serveur, dans le dossier où OneUptime a été installé. Les commandes pour Kubernetes utilisent le nom de release `my-oneuptime`, comme dans [Kubernetes et Helm](/docs/installation/kubernetes) : mettez le vôtre à sa place, et ajoutez `-n <namespace>` à chacune quand OneUptime ne s'exécute pas dans l'espace de noms courant de kubectl. Elles joignent les PostgreSQL, ClickHouse et Valkey fournis avec OneUptime. Si vous exécutez les vôtres, lancez les mêmes requêtes avec votre propre client.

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

`diagnose.sh` affiche la même chose, et vérifie aussi les pods, les volumes et l'ingress : voir [Dépannage](/docs/installation/kubernetes#dépannage).
:::

## Magasins de données qui ne répondent pas

### PostgreSQL ne répond pas

PostgreSQL contient les projets, les moniteurs, les incidents, les pages de statut et les utilisateurs. Tant qu'il ne répond pas, OneUptime ne peut rien lire ni enregistrer. Les causes habituelles, de la plus probable à la moins probable : son conteneur ou son pod s'est arrêté ou redémarre sans cesse, son disque est plein, le mot de passe avec lequel OneUptime se connecte n'est pas celui de PostgreSQL, il a manqué de mémoire, ou toutes les connexions sont prises.

When the finding says PostgreSQL's disk is full, see [PostgreSQL disk](#postgresql-disk). When it says OneUptime's pool is full while PostgreSQL answers, PostgreSQL runs: see [PostgreSQL connection pool](#postgresql-connection-pool).

:::tabs
@tab Docker Compose
Voyez s'il tourne, et lisez pourquoi il s'est arrêté :

```bash
npm run ps
npm run logs --services=postgres
df -h
```

Un disque plein : libérez de l'espace sur le serveur, puis exécutez `npm start`. `password authentication failed` dans le journal : remettez dans `DATABASE_PASSWORD` de `config.env` le mot de passe avec lequel PostgreSQL a été créé, puis exécutez `npm start`. Sinon, exécutez `npm start` pour le redémarrer.
@tab Kubernetes
Voyez s'il tourne, et lisez pourquoi il s'est arrêté :

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` dans `kubectl describe` : augmentez `postgresql.primary.resources.limits.memory` dans vos valeurs Helm. Un disque plein : augmentez `postgresql.primary.persistence.size`. Exécutez ensuite `helm upgrade`. Avec votre propre PostgreSQL (`externalPostgres`), vérifiez qu'il tourne et que ce cluster peut le joindre.
:::

### ClickHouse ne répond pas

ClickHouse contient les journaux, les métriques, les traces et les résultats des moniteurs. Tant qu'il ne répond pas, rien de tout cela n'est enregistré. Les causes habituelles : son conteneur ou son pod s'est arrêté, son disque est plein, ou il a manqué de mémoire.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=clickhouse
df -h
```

Un disque plein : libérez de l'espace sur le serveur, et activez l'élagage automatique sur la page **ClickHouse** de Santé OneUptime, puis exécutez `npm start`.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` dans `kubectl describe` : augmentez `clickhouse.resources.limits.memory`. Un disque plein : augmentez `clickhouse.persistence.size`. Exécutez ensuite `helm upgrade`.
:::

### Valkey ne répond pas

Valkey contient les files d'attente des tâches en arrière-plan et les mises à jour en direct. Tant qu'il ne répond pas, les tâches en arrière-plan et les mises à jour en direct s'arrêtent. Quand les files d'attente tournent sur un Valkey à elles (`VALKEY_QUEUE_HOST`, ou `valkey.queue.enabled` dans les valeurs Helm), le constat indique **Valkey de files d'attente**, et l'ingestion de télémétrie et les mises à jour des sondes s'arrêtent aussi. Les causes habituelles : son conteneur ou son pod s'est arrêté, il a manqué de mémoire, ou le mot de passe avec lequel OneUptime se connecte n'est pas celui de Valkey.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

La dernière commande répond `PONG` quand Valkey fonctionne. Exécutez `npm start` pour le redémarrer. Avec votre propre Valkey, vérifiez que `VALKEY_HOST` et `VALKEY_QUEUE_HOST` dans `config.env` le nomment, et que le serveur peut le joindre.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0 my-oneuptime-valkey-queue-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

Il n'y a de pod `my-oneuptime-valkey-queue-0` qu'avec `valkey.queue.enabled`. `OOMKilled` dans `kubectl describe pod` : augmentez `valkey.master.resources.limits.memory` (`valkey.queue.master.resources.limits.memory` pour le Valkey des files d'attente), puis exécutez `helm upgrade`.
:::

## Santé de PostgreSQL

### Connexions PostgreSQL

PostgreSQL approche de `max_connections`. Une fois toutes les connexions prises, il refuse les nouvelles, et les requêtes et les tâches en arrière-plan échouent.

:::tabs
@tab Docker Compose
Voyez qui détient les connexions :

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Exécutez PgBouncer : démarrez le profil `pgbouncer` de `docker-compose.scale.yml`, avec `DATABASE_HOST=pgbouncer` et `DATABASE_PORT=6432` dans `config.env`. Ou augmentez `POSTGRES_MAX_CONNECTIONS` dans `config.env`. Exécutez ensuite `npm start`.
@tab Kubernetes
Voyez qui détient les connexions :

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Définissez `pgbouncer.enabled: true` dans vos valeurs Helm. Ou augmentez le `max_connections` de PostgreSQL et réduisez `deployment.databaseMaxOpenConnections`, les connexions qu'ouvre chaque pod. Exécutez ensuite `helm upgrade`.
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

### Attentes de verrous PostgreSQL

Des requêtes attendent des verrous que d'autres requêtes détiennent. Les requêtes HTTP et les tâches en arrière-plan qui ont besoin des mêmes lignes attendent avec elles. La cause habituelle est une longue transaction, ou une requête laissée en cours par un processus qui s'est arrêté.

La page **PostgreSQL** de Santé OneUptime les liste sous **Attentes de verrous**, sur chaque édition : chaque requête qui attend, la requête qui détient son verrou, et les instructions qui mettent fin à cette dernière. Exécutez-les avec `psql`, comme ci-dessous : la première annule la requête, et la seconde met fin à sa connexion, ce qui met fin aussi à une transaction laissée ouverte.

:::tabs
@tab Docker Compose
Listez chaque requête en attente, la requête qui la bloque, et depuis combien de temps elle attend :

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Mettez fin à la requête bloquante avec son `blocking_pid`, en douceur d'abord :

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Listez chaque requête en attente, la requête qui la bloque, et depuis combien de temps elle attend :

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Mettez fin à la requête bloquante avec son `blocking_pid`, en douceur d'abord :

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

### Âge des ID de transaction PostgreSQL

PostgreSQL numérote les transactions, et doit geler les anciennes lignes avant d'épuiser les numéros. Quand l'autovacuum ne suit pas, l'âge du plus ancien ID de transaction se rapproche de la limite, à laquelle PostgreSQL cesse d'accepter les écritures pour protéger les données. Les causes habituelles : l'autovacuum est désactivé ou trop lent, ou une transaction restée longtemps ouverte l'empêche de geler les lignes.

:::tabs
@tab Docker Compose
Voyez l'âge de chaque base de données, les tables les plus anciennes, et les transactions qui restent ouvertes :

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Mettez fin à une transaction ouverte depuis des heures avec `pg_terminate_backend(<pid>)`, et gelez les tables les plus anciennes :

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Voyez l'âge de chaque base de données, les tables les plus anciennes, et les transactions qui restent ouvertes :

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Mettez fin à une transaction ouverte depuis des heures avec `pg_terminate_backend(<pid>)`, et gelez les tables les plus anciennes :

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

### Réplica en lecture PostgreSQL

OneUptime envoie les requêtes en lecture seule à un réplica en lecture, et ce réplica ne répond pas : elles vont donc à la base principale à la place. Rien n'est perdu, mais la base principale fait tout le travail.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` et `DATABASE_READ_REPLICA_PORT` dans `config.env` nomment le réplica. Voyez leur valeur, et pourquoi l'application n'a pas pu le joindre :

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs --services=app | grep -i replica
```

Démarrez le réplica, ou corrigez son adresse, puis exécutez `npm start`. Pour ne plus l'utiliser, videz `DATABASE_READ_REPLICA_HOST` et exécutez `npm start`.
@tab Kubernetes
Avec CloudNativePG, le chart dirige OneUptime vers son Service en lecture seule quand `postgresOperator.cnpg.instances` est supérieur à 1. Avec votre propre PostgreSQL, `externalPostgres.readReplica.host` et `externalPostgres.readReplica.port` nomment le réplica. Voyez si les réplicas tournent :

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Démarrez le réplica, ou corrigez son adresse, puis exécutez `helm upgrade`. Pour ne plus l'utiliser, définissez `postgresOperator.cnpg.readReplica.enabled: false`, ou videz `externalPostgres.readReplica.host`.
:::

### Paramètres de session PostgreSQL

OneUptime demande `lock_timeout` et `jit=off` à PostgreSQL quand il se connecte. Un pooler de connexions placé devant PostgreSQL, comme votre propre PgBouncer, les a supprimés : une requête peut donc attendre un verrou sans fin.

:::tabs
@tab Docker Compose
Connectez-vous à travers votre pooler avec votre propre client et exécutez `SHOW lock_timeout; SHOW jit;` pour voir ce qu'obtient une session. Définissez-les sur la base de données, pour que chaque session les ait quoi que supprime le pooler :

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Ou ajoutez `options` à `ignore_startup_parameters` dans la configuration de votre PgBouncer.
@tab Kubernetes
Le PgBouncer du chart les transmet déjà (`pgbouncer.ignoreStartupParameters`), et son PostgreSQL est livré avec `lock_timeout`. Avec votre propre pooler ou PostgreSQL, définissez-les sur la base de données :

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Pour un PostgreSQL externe, exécutez les mêmes instructions avec votre propre client.
:::

### Certificat TLS de PostgreSQL

OneUptime se connecte à PostgreSQL en TLS sans vérifier le certificat de PostgreSQL. La connexion est chiffrée, mais quiconque peut s'interposer entre eux peut se faire passer pour la base de données et lire ce que OneUptime lui envoie. Une fois qu'il vérifie le certificat, OneUptime ne se connecte que si l'AC que vous indiquez, ou à défaut une AC publique, l'a signé pour l'hôte auquel il se connecte.

:::tabs
@tab Docker Compose
Voyez ce que demande `config.env` :

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Définissez `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, mettez l'AC qui a signé le certificat de PostgreSQL dans `DATABASE_SSL_CA`, sauf si c'est une AC publique, et exécutez `npm start`. Quand le certificat ne passe pas la vérification, OneUptime ne se connecte pas, et le journal de l'application dit pourquoi :

```bash
npm run logs --services=app | grep "TLS verification of PostgreSQL"
```
@tab Kubernetes
Voyez ce que l'application reçoit de vos valeurs :

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Définissez `externalPostgres.ssl.verify: true`, avec l'AC qui a signé le certificat de PostgreSQL dans `externalPostgres.ssl.ca`, sauf si c'est une AC publique, et exécutez `helm upgrade`. Quand le certificat ne passe pas la vérification, OneUptime ne se connecte pas, et l'application et le Job de migration journalisent pourquoi :

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS verification of PostgreSQL"
```
:::

## Santé de Valkey

### Politique d'éviction Valkey

Valkey supprime des clés pour faire de la place quand sa `maxmemory-policy` n'est pas `noeviction`. Les files d'attente des tâches en arrière-plan et leurs verrous vivent dans Valkey : il peut donc supprimer une tâche ou un verrou sans rien dire.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

Le Valkey fourni avec OneUptime démarre avec `noeviction`. Avec le vôtre, définissez `maxmemory-policy noeviction` dans sa configuration.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

Le Valkey du chart démarre avec `noeviction` : gardez-le si vous définissez `valkey.commonConfiguration`. Avec votre propre Valkey ou un Valkey managé, définissez-y `maxmemory-policy noeviction`.
:::

### Mémoire Valkey

Valkey approche de sa `maxmemory`. Une fois plein, il refuse les écritures : les tâches en arrière-plan ne peuvent plus être mises en file d'attente, et la télémétrie est refusée.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Augmentez `VALKEY_MAX_MEMORY` dans `config.env` (`2gb` si vide), puis exécutez `npm start`. Si les files d'attente continuent de grossir, les workers sont en retard : voir [Quand aucun serveur ne traite les files d'attente](/docs/self-hosted/architecture#quand-aucun-serveur-ne-traite-les-files-dattente).
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Augmentez `valkey.master.resources.limits.memory` (la `maxmemory` de Valkey en est une part), ou définissez `valkey.maxmemory`. Pour séparer les files d'attente du cache, définissez `valkey.queue.enabled: true`. Exécutez ensuite `helm upgrade`.
:::

### Évictions de clés Valkey

Valkey a supprimé des clés pour faire de la place, et avec elles des tâches en arrière-plan, des compteurs de limite de débit ou des verrous. Cela arrive quand la politique d'éviction n'est pas `noeviction` et que la mémoire est pleine. Corrigez les deux, comme dans [Politique d'éviction Valkey](#politique-déviction-valkey) et [Mémoire Valkey](#mémoire-valkey).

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

### Connexions rejetées par Valkey

Valkey a refusé des connexions parce qu'il a atteint `maxclients`. Chaque connexion de l'application, d'un worker ou d'une sonde compte.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Exécutez moins de conteneurs `app` et `worker`, ou augmentez `maxclients` dans la configuration de votre propre Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Réduisez le nombre maximal de réplicas de l'application, du worker et du telemetry writer, ou augmentez `maxclients` avec `valkey.commonConfiguration`, puis exécutez `helm upgrade`.
:::

### Persistance Valkey

Valkey n'a pas pu écrire sur son disque. Tant qu'il ne le peut pas, il peut refuser toute écriture avec une erreur `MISCONF`. Les causes habituelles : un disque plein, un volume sur lequel il ne peut pas écrire, ou un hôte qui ne le laisse pas faire de fork.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs --services=valkey
df -h
```

Libérez de l'espace sur le serveur. Si le journal indique que le fork a échoué, définissez `vm.overcommit_memory = 1` sur l'hôte avec `sysctl`. Exécutez ensuite `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

Un volume plein : augmentez `valkey.master.persistence.size`, puis exécutez `helm upgrade`.
:::

## Santé de ClickHouse

### Contre-pression d'insertion ClickHouse

ClickHouse refuse des insertions : OneUptime retient donc la télémétrie et ses workers attendent. Les causes habituelles : son disque est presque plein, les fusions sont en retard ([Parties actives ClickHouse](#parties-actives-clickhouse)), ou trop d'insertions s'exécutent à la fois.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```

Libérez de l'espace disque, puis réduisez `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` dans `config.env` pour que moins d'insertions s'exécutent à la fois, et exécutez `npm start`.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Augmentez `clickhouse.persistence.size` quand le disque est presque plein, et réduisez `app.telemetryFanInMaxConcurrentInserts` (et `worker.telemetryFanInMaxConcurrentInserts` avec `worker.enabled`) pour que moins d'insertions s'exécutent à la fois. Exécutez ensuite `helm upgrade`.
:::

Sur la page **ClickHouse** de Santé OneUptime, **Capacité ClickHouse** montre les disques et ce que contient chaque table, et **Mutations et fusions** montre les fusions en cours et les réglages qui limitent les insertions et les fusions.

### Mutations ClickHouse

ClickHouse n'a pas réussi à exécuter des mutations : les instructions `ALTER TABLE ... DELETE` et `UPDATE` qu'utilisent la rétention et l'élagage. Une mutation en échec est retentée, et bloque les mutations qui la suivent sur sa table.

La page **ClickHouse** de Santé OneUptime les liste sous **Mutations et fusions**, sur chaque édition : chaque mutation que ClickHouse n'a pas terminée, pourquoi chacune a échoué, et l'instruction qui la tue. Corrigez ce qui l'a fait échouer, souvent un disque plein. Pour tuer une mutation qui ne peut pas aboutir, exécutez son instruction avec `clickhouse-client`, comme ci-dessous.

:::tabs
@tab Docker Compose
Listez les mutations en échec, avec la raison de chaque échec :

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrigez ce que nomme `latest_fail_reason`, souvent un disque plein. Pour arrêter une mutation qui ne peut pas aboutir, mettez l'instruction qu'affiche la page entre les guillemets :

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Listez les mutations en échec, avec la raison de chaque échec :

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrigez ce que nomme `latest_fail_reason`, souvent un disque plein. Pour arrêter une mutation qui ne peut pas aboutir, mettez l'instruction qu'affiche la page entre les guillemets :

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Parties actives ClickHouse

Chaque insertion écrit une partie, et ClickHouse fusionne les parties en arrière-plan. Une partition avec trop de parties actives signifie que les fusions sont en retard ; à 300, ClickHouse refuse les insertions dans cette partition. Les causes habituelles : beaucoup de petites insertions, ou un ClickHouse qui manque de CPU ou de vitesse de disque pour ses fusions.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime regroupe déjà les insertions de télémétrie par lots. Faites des lots plus gros et moins nombreux : augmentez `TELEMETRY_FANIN_MAX_WAIT_MS` et réduisez `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` dans `config.env`, puis exécutez `npm start`. Donnez plus de CPU au serveur si les fusions prennent encore du retard.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime regroupe déjà les insertions de télémétrie par lots. Faites des lots plus gros et moins nombreux : augmentez `app.telemetryFanInMaxWaitMs` et réduisez `app.telemetryFanInMaxConcurrentInserts` (de même sous `worker` avec `worker.enabled`). Donnez plus de CPU à ClickHouse avec `clickhouse.resources`. Exécutez ensuite `helm upgrade`.
:::

### Disque ClickHouse

Le disque de ClickHouse se remplit. Une fois qu'il est plein, ClickHouse cesse d'enregistrer la télémétrie.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Donnez plus d'espace au disque du serveur, ou faites conserver moins de données à OneUptime : activez l'élagage automatique sous **Politique de capacité ClickHouse** sur la page **ClickHouse** de Santé OneUptime, et raccourcissez la rétention des projets qui envoient le plus.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Augmentez `clickhouse.persistence.size` et exécutez `helm upgrade` : le chart agrandit le volume sur place quand sa classe de stockage le permet. Ou activez l'élagage automatique sous **Politique de capacité ClickHouse** sur la page **ClickHouse** de Santé OneUptime.
:::

Un disque dont OneUptime prévoit qu'il sera bientôt plein se corrige de la même façon : [Quand il se remplit](/docs/self-hosted/clickhouse-disk#quand-il-se-remplit) explique comment OneUptime le prévoit.

### Schéma ClickHouse

Chaque mise à niveau synchronise les tables de ClickHouse avec les modèles de la version. La synchronisation ne fait qu'ajouter : une colonne dont le type diffère du modèle reste telle quelle, et une vue matérialisée qu'elle ne peut pas créer est laissée de côté, si bien que la télémétrie qu'alimente cette vue n'est plus alimentée. La page **Migrations** de Santé OneUptime liste ce que la dernière synchronisation n'a pas pu faire. Une migration de données de la version peut encore y remédier. Quand il n'en reste aucune, ouvrez une issue sur le GitHub de OneUptime avec ce que liste cette page : modifier une colonne, ou reconstruire une vue, est le travail d'une migration de données.

:::tabs
@tab Docker Compose
OneUptime synchronise le schéma à son démarrage. Lisez ce que la synchronisation a journalisé, et le type de la colonne dans ClickHouse :

```bash
npm run logs --services=app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Le Job de migration du chart synchronise le schéma, une fois à chaque `helm upgrade`. Lisez ce que la synchronisation a journalisé, et le type de la colonne dans ClickHouse :

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Avec `migrate.enabled: false`, les pods de l'application le synchronisent à leur démarrage : lisez plutôt `kubectl logs deploy/my-oneuptime-app --tail=2000`.
:::

### Entrées du journal d'audit non stockées

Un worker stocke chaque entrée du journal d'audit dans ClickHouse, et réessaie pendant environ un jour quand ClickHouse la refuse. Le constat indique combien d'entrées, au moins, ne sont toujours pas stockées : la file d'attente du journal d'audit conserve les tâches qui les contiennent, les 10 000 plus récentes, jusqu'à ce qu'un administrateur principal les relance ou les abandonne, et les entrées ne sont stockées nulle part ailleurs. Trouvez d'abord pourquoi ClickHouse refuse les insertions, par exemple un disque sans place : voir [Quand ClickHouse refuse la télémétrie](/docs/self-hosted/clickhouse-disk#quand-clickhouse-refuse-la-télémétrie). Une fois qu'il les accepte, choisissez **Réessayer** sous ce constat sur la première page de **Santé OneUptime** dans l'Admin Dashboard. **Abandonner** les supprime définitivement. Voir [Quand des entrées du journal d'audit n'ont pas pu être stockées](/docs/self-hosted/architecture#quand-des-entrées-du-journal-daudit-nont-pas-pu-être-stockées).

:::tabs
@tab Docker Compose
`npm run doctor` indique combien d'entrées ne sont pas stockées, jusqu'à ce qu'elles soient stockées ou abandonnées :

```bash
npm run doctor
```
@tab Kubernetes
`helm test` indique combien d'entrées ne sont pas stockées, jusqu'à ce qu'elles soient stockées ou abandonnées :

```bash
helm test my-oneuptime --logs
```
:::

## Télémétrie et horloges

### Télémétrie refusée

OneUptime refuse la télémétrie qu'il ne peut pas suivre, et demande aux émetteurs de réessayer plus tard. Il refuse la télémétrie de tous les projets tant que le Valkey de ses files d'attente utilise plus de `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` de sa mémoire, et un type de télémétrie d'un projet tant que plus de `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` lots de ce type attendent. Les moniteurs continuent leurs vérifications dans les deux cas.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs --services=app
```

Pour tous les projets : donnez plus de mémoire à Valkey avec `VALKEY_MAX_MEMORY` dans `config.env`, puis trouvez pourquoi la file d'attente contient autant : des workers en retard, ou ClickHouse qui refuse ce qu'ils stockent. Pour un seul projet : définissez ses budgets sur sa page **Budgets d'ingestion**, ou augmentez `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` dans `config.env`. Exécutez ensuite `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

Pour tous les projets : augmentez `valkey.master.resources.limits.memory` (`valkey.queue.master.resources.limits.memory` pour un Valkey des files d'attente à part), puis trouvez pourquoi la file d'attente contient autant : des workers en retard, ou ClickHouse qui refuse ce qu'ils stockent. Pour un seul projet : définissez ses budgets sur sa page **Budgets d'ingestion**, ou augmentez `telemetry.projectQueueLimit`. Exécutez ensuite `helm upgrade`.
:::

### Horloges en désaccord

L'horloge de l'application de OneUptime et celle d'un magasin de données diffèrent. OneUptime compare les heures que les deux écrivent : les moniteurs et les sondes peuvent donc sembler en retard ou hors ligne, et des données peuvent manquer dans les graphiques. Activez la synchronisation de l'heure, avec chrony ou systemd-timesyncd, partout où une horloge est décalée.

:::tabs
@tab Docker Compose
Les conteneurs utilisent l'horloge de l'hôte. Vérifiez-la sur le serveur, et sur l'hôte du magasin de données s'il tourne ailleurs :

```bash
timedatectl status
```

`System clock synchronized: no` : activez la synchronisation de l'heure, par exemple avec `sudo timedatectl set-ntp true`.
@tab Kubernetes
Les pods utilisent l'horloge de leur nœud. Comparez celle de l'application et celle de chaque magasin de données avec la vôtre :

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- date -u
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Activez la synchronisation de l'heure sur chaque nœud dont l'horloge est décalée, et sur l'hôte du magasin de données s'il tourne hors du cluster.
:::

## Sondes

### Regroupement par lots des sondes

Une sonde exécute de nombreux workers de surveillance qui récupèrent chacun peu de moniteurs à la fois : elle demande donc du travail à PostgreSQL bien plus souvent que nécessaire. Moins de workers qui récupèrent chacun plus de moniteurs en vérifient autant avec moins de requêtes.

:::tabs
@tab Docker Compose
`config.env` règle les deux sondes qu'exécute OneUptime : augmentez `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (par exemple à `50`) et réduisez `GLOBAL_PROBE_1_MONITORING_WORKERS`, et de même pour `GLOBAL_PROBE_2_`. Exécutez ensuite `npm start`. Une sonde que vous exécutez vous-même prend `PROBE_MONITOR_FETCH_LIMIT` et `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Augmentez `probes.<name>.monitorFetchLimit` (par exemple à `50`) et réduisez `probes.<name>.monitoringWorkers` dans vos valeurs Helm, puis exécutez `helm upgrade`. Une sonde que vous exécutez vous-même prend `PROBE_MONITOR_FETCH_LIMIT` et `PROBE_MONITORING_WORKERS`.
:::

### Pings ICMP de la sonde

La sonde ne peut pas envoyer de pings ICMP natifs : les moniteurs Ping se rabattent donc sur une autre méthode, ou échouent. Une sonde a besoin de la capacité `NET_RAW`, ou d'un `net.ipv4.ping_group_range` qui inclut son utilisateur.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```

Les sondes `probe-1` et `probe-2` de OneUptime reçoivent `NET_RAW`. Une sonde que vous exécutez vous-même : ajoutez `--cap-add NET_RAW` à son `docker run`, ou `cap_add: [NET_RAW]` à son service Compose.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Le chart donne la capacité `NET_RAW` à ses sondes. Un niveau d'admission Pod Security ou une politique qui la retire empêche les pings de fonctionner : autorisez-la pour les pods de la sonde, ou définissez le sysctl `net.ipv4.ping_group_range` à `0 2147483647` dans leur contexte de sécurité de pod.
:::

### Navigateur synthétique de la sonde

La sonde ne peut pas exécuter de façon fiable les vérifications synthétiques dans le navigateur : Chromium est absent, ou `/dev/shm` est trop petit pour lui.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
sh Scripts/Install/WithConfig.sh docker compose exec probe-1 df -h /dev/shm
```

L'image de sonde de OneUptime contient Chromium. Donnez à la sonde au moins 512 Mio de mémoire partagée : `GLOBAL_PROBE_1_SHM_SIZE` (ou `GLOBAL_PROBE_2_SHM_SIZE`) dans `config.env`, `512m` quand il est vide. Exécutez ensuite `npm start`.
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-probe-one -- df -h /dev/shm
```

Le chart monte un `/dev/shm` en mémoire, de la taille de `probes.<name>.syntheticMonitorSharedMemorySizeLimit`, `512Mi` quand il est vide : augmentez-le si les vérifications manquent de mémoire partagée, puis exécutez `helm upgrade`. Utilisez l'image de sonde que livre OneUptime, qui contient Chromium.
:::

### Santé des réplicas de sonde

Des copies d'une sonde sont en difficulté : leurs moniteurs sont donc vérifiés en retard, ou pas du tout. Chaque type de difficulté est un constat à part : il nomme les copies par leur nom d'hôte, et le réglage à modifier pour ce type. Sous **Réplicas de sonde**, sur la page **Sondes globales** de Santé OneUptime, chaque copie de chaque sonde connectée est listée avec son nom d'hôte, sa version, le moment de son dernier rapport et ce qui ne va pas chez elle.

- **Résultats perdus** : la sonde n'a pas pu remettre des résultats de vérification à OneUptime. OneUptime redémarrait ou était injoignable, ou a répondu qu'il était occupé pendant que sa file d'attente était pleine, et le journal de la sonde dit lequel. Aucun réglage de la sonde ne les fait revenir : corrigez la cause, puis redémarrez la sonde, car le compte court depuis son démarrage.
- **Vérifications synthétiques en attente** : elle a plus de vérifications synthétiques qu'elle n'en exécute à la fois. Laissez-la en exécuter davantage, et donnez-lui la mémoire nécessaire : jusqu'à 1,5 Gio chacune.
- **Interrogations d'équipements en attente** : elle interroge à la fois autant d'équipements réseau que sa limite le permet. Laissez-la en interroger davantage, et donnez-lui le CPU en conséquence.
- **Manque de CPU** : elle se bloque, si bien que ses vérifications peuvent expirer et leurs moniteurs sembler hors service. Donnez-lui plus de CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
docker stats --no-stream
```

Définissez ceux-ci dans `config.env` pour `probe-1`, ou les mêmes avec `GLOBAL_PROBE_2_` pour `probe-2`, puis exécutez `npm start` :

- Vérifications synthétiques en attente : augmentez `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Une fois qu'il est défini, `npm start` ne fixe aucune limite de mémoire à la sonde : le serveur doit donc disposer de cette mémoire.
- Interrogations d'équipements en attente : augmentez `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- Manque de CPU : les sondes n'ont pas de réglage de CPU. Donnez plus de CPU au serveur, ou réduisez `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Définissez ceux-ci dans vos valeurs Helm, puis exécutez `helm upgrade` :

- Vérifications synthétiques en attente : augmentez `probes.<name>.syntheticMonitorMaxConcurrency`, et `probes.<name>.resources.limits.memory` en conséquence, environ 1,5 Gio pour chacune. La sonde en exécute à la fois autant que sa limite de mémoire le permet, jusqu'à 4 : tant que la limite la restreint à moins, augmentez la limite.
- Interrogations d'équipements en attente : augmentez `probes.<name>.networkDevicePollConcurrency`.
- Manque de CPU : augmentez `probes.<name>.resources.requests.cpu`, et sa limite de CPU en même temps, si elle en a une.
:::

Une sonde que vous exécutez vous-même prend `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` et `PROBE_MONITORING_WORKERS`.

### Horloge de la sonde

L'horloge d'une sonde globale était décalée de plus de 30 secondes par rapport à celle de OneUptime quand elle s'est signalée ; le constat indique de combien. Les codes à usage unique qu'elle génère pour les moniteurs qui se connectent avec eux peuvent échouer, et les heures qu'elle inscrit sur ses vérifications sont décalées d'autant. Au-delà de cinq minutes, c'est un point à corriger. Activez la synchronisation de l'heure, avec chrony ou systemd-timesyncd, là où tourne la sonde.

:::tabs
@tab Docker Compose
Les sondes `probe-1` et `probe-2` de OneUptime utilisent l'horloge du serveur. Vérifiez-la :

```bash
timedatectl status
```

`System clock synchronized: no` : activez la synchronisation de l'heure, par exemple avec `sudo timedatectl set-ntp true`.
@tab Kubernetes
Les pods d'une sonde utilisent l'horloge de leur nœud. Comparez celle de la sonde avec celle de l'application :

```bash
kubectl exec deploy/my-oneuptime-probe-one -- date -u
kubectl exec deploy/my-oneuptime-app -- date -u
```

Activez la synchronisation de l'heure sur le nœud dont l'horloge est décalée.
:::

### Accès à Internet de la sonde

Une sonde globale a joint Internet, puis en a perdu l'accès. À son démarrage, puis toutes les dix minutes, elle interroge des sites bien connus en HTTPS, à travers ses propres réglages de proxy, et depuis l'heure que nomme le constat, elle n'en a joint aucun. Jusqu'à ce qu'elle les joigne de nouveau, elle retient les résultats de ses vérifications échouées d'adresses publiques, si bien que leurs moniteurs gardent leur statut au lieu d'ouvrir chacun un incident, et elle transmet toujours ses vérifications d'adresses privées. Une exécution de **Tester le moniteur** n'est jamais retenue. Rétablissez l'accès de la sonde à Internet : ses règles de pare-feu, son proxy (`HTTP_PROXY`, `HTTPS_PROXY`), son résolveur DNS et sa passerelle NAT. Une sonde qui n'a joint aucun de ces sites depuis son démarrage est considérée comme isolée (air-gapped), et transmet ses vérifications échouées comme avant. Une sonde que vous exécutez vous-même les transmet toutes avec `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Le journal de la sonde indique quand elle a perdu son accès, pourquoi, et quand elle a de nouveau joint Internet :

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

### Accord des sondes

Une sonde globale a vu échouer la plupart de ses vérifications de moniteurs que d'autres sondes ont vus fonctionner au cours des 10 dernières minutes : le chemin entre cette sonde et ces moniteurs est donc plus probablement en cause que les moniteurs eux-mêmes. Seuls les moniteurs que vérifient deux sondes ou plus sont comptés. Comparez ce que cette sonde peut joindre avec ce que peuvent joindre les autres sondes : ses règles de pare-feu, son proxy, son résolveur DNS et ses routes vers les adresses de ces moniteurs. Son journal indique pourquoi chaque vérification a échoué :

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

## Adresse et certificats

### Adresse visiteur partagée

Plusieurs personnes se sont connectées depuis une même adresse de réseau privé. OneUptime compte un visiteur selon son adresse : il les compte donc comme un seul visiteur, et les échecs de connexion d'une personne peuvent bloquer les autres. Le plus souvent, quelque chose placé devant OneUptime lui transmet chaque visiteur depuis une adresse à lui. Rien n'est à changer si ces personnes partagent un même ordinateur ou un même VPN.

Un proxy à vous peut transmettre l'adresse de chaque visiteur, mais OneUptime ne peut s'y fier que tant que le proxy est la seule voie d'entrée : quiconque joint OneUptime en contournant le proxy choisit l'adresse que voit OneUptime. Faites donc d'abord du proxy la seule voie d'entrée, puis comptez-le.

:::tabs
@tab Docker Compose
Sans proxy à vous, c'est Docker : il présente à OneUptime toutes les personnes qui arrivent en IPv6 sous une seule adresse. Activez IPv6 pour le réseau de OneUptime, comme le montre [Adresses des visiteurs](/docs/installation/docker-compose#adresses-des-visiteurs).

Derrière un proxy à vous sur ce serveur, publiez les ports de OneUptime uniquement sur l'adresse de bouclage, pour que les visiteurs ne le joignent qu'à travers le proxy. Comptez ensuite le proxy :

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` compte votre proxy et l'ingress de OneUptime : ajoutez-en un pour chaque proxy supplémentaire qui complète `X-Forwarded-For`, comme un CDN. Exécutez ensuite `npm start`. Avec le proxy sur une autre machine, ne laissez que le proxy joindre les ports 80 et 443, avec votre pare-feu. [Utiliser votre propre reverse proxy](/docs/installation/docker-compose#utiliser-votre-propre-reverse-proxy) détaille chaque étape.
@tab Kubernetes
Avec le Service de la passerelle du chart en `LoadBalancer` ou en `NodePort`, gardez l'adresse de chaque visiteur jusqu'à la passerelle. Définissez ceci dans vos valeurs Helm, puis exécutez `helm upgrade` :

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Derrière votre propre contrôleur d'ingress (`ingress.enabled`), définissez plutôt `externalTrafficPolicy: Local` sur le Service du contrôleur lui-même. Le chart rend le Service de la passerelle interne, pour que le contrôleur soit la seule voie d'entrée, et définit `trustedProxyHops` selon la classe du contrôleur.

Un équilibreur de charge qui termine lui-même la connexion, comme un AWS Classic Load Balancer, présente sa propre adresse quelle que soit la politique : placez devant un contrôleur d'ingress qui lit le protocole PROXY, et faites entrer les gens par l'Ingress du chart. N'augmentez pas `trustedProxyHops` pour compenser une adresse partagée : au-delà des proxys que traverse réellement un visiteur, OneUptime lit une entrée que le visiteur écrit lui-même.
:::

### Mises à jour en direct

Les pages se mettent à jour d'elles-mêmes par une connexion à `/realtime/socket`. Un proxy placé devant OneUptime qui ne transmet pas les en-têtes `Upgrade` et `Connection` bloque les WebSockets ; un proxy qui ferme les connexions qui restent ouvertes les coupe ; un proxy qui répartit les requêtes de long polling d'une page entre plusieurs serveurs App casse la solution de repli.

:::tabs
@tab Docker Compose
Votre proxy doit transmettre les en-têtes `Upgrade` et `Connection` pour `/realtime/socket`, et garder les connexions ouvertes plus d'une minute. [Configurer le proxy](/docs/installation/docker-compose#configurer-le-proxy) donne les réglages pour Caddy, NGINX et Traefik.
@tab Kubernetes
La passerelle de OneUptime transmet les WebSockets. Derrière votre propre contrôleur d'ingress, réglez ses délais de lecture et d'envoi au-delà d'une minute, et laissez-le transmettre les WebSockets : voir [Les mises à jour en direct n'atteignent pas le navigateur](/docs/installation/kubernetes#les-mises-à-jour-en-direct-natteignent-pas-le-navigateur).
:::

### Certificat TLS

Le certificat de l'un des domaines de OneUptime a expiré : les navigateurs le refusent donc. OneUptime renouvelle lui-même les certificats qu'il a obtenus de Let's Encrypt ; quand le renouvellement échoue, les causes habituelles sont un enregistrement DNS qui ne pointe plus vers le serveur, ou des ports 80 et 443 que Let's Encrypt ne peut pas joindre.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Faites pointer l'enregistrement DNS du domaine vers le serveur, ouvrez les ports 80 et 443 à Internet, puis exécutez `npm start`.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Faites pointer l'enregistrement DNS du domaine vers l'équilibreur de charge du cluster, et laissez Let's Encrypt joindre les ports 80 et 443. Avec cert-manager, `kubectl describe certificate` indique pourquoi le certificat n'a pas été renouvelé.
:::

### Vérification des certificats TLS

`NODE_TLS_REJECT_UNAUTHORIZED=0` désactive la vérification des certificats pour chaque connexion HTTPS qu'établit OneUptime : n'importe qui sur le réseau peut donc lire et modifier ce qu'il envoie. Faites plutôt confiance à l'autorité de certification qu'utilise votre réseau.

:::tabs
@tab Docker Compose
Retirez `NODE_TLS_REJECT_UNAUTHORIZED` de `config.env`. Placez le certificat de votre autorité de certification dans un fichier, et nommez ce fichier avec `NODE_EXTRA_CA_CERTS`. Exécutez ensuite `npm start`.
@tab Kubernetes
Retirez `NODE_TLS_REJECT_UNAUTHORIZED` de vos valeurs Helm et de tout `extraEnv`. Montez le certificat de votre autorité de certification dans les pods et nommez-le avec `NODE_EXTRA_CA_CERTS`. Exécutez ensuite `helm upgrade`.
:::

### Certificats des domaines personnalisés

OneUptime commande un certificat à Let's Encrypt pour chaque domaine personnalisé qu'ajoutent les projets, et le renouvelle de lui-même. Quand les commandes d'un domaine échouent sans cesse, le constat le nomme, selon le côté où se trouve la cause :

- Une cause que seul le projet du domaine peut corriger, comme son enregistrement DNS ou CAA : rien ne change sur ce serveur. Le **Statut** du domaine, sur la page **Domaines personnalisés** de son projet, indique pourquoi, et OneUptime continue d'essayer.
- Une cause du côté de ce serveur, comme un port 80 que Let's Encrypt ne peut pas joindre, ou Let's Encrypt injoignable depuis ici : chaque commande journalise la raison donnée par Let's Encrypt à côté du domaine. Corrigez-la, et OneUptime les renouvelle de lui-même.

Un certificat qu'un projet a téléversé n'est renouvelé que par le projet : il téléverse le certificat renouvelé sur sa page **Domaines personnalisés**.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

Lisez aussi `npm run logs --services=worker` quand les conteneurs `worker` tournent. Ouvrez le port 80 de ce serveur à Internet, et laissez-le joindre Let's Encrypt.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

Lisez aussi `kubectl logs deploy/my-oneuptime-worker` avec `worker.enabled`. Laissez Let's Encrypt joindre le port 80 à travers votre équilibreur de charge ou votre ingress, et les pods joindre Let's Encrypt.
:::

## Réglages, licence et messagerie

### Configuration d'environnement

Un réglage que OneUptime a lu au démarrage a une valeur qu'il ne peut pas utiliser : il s'est donc rabattu sur la valeur par défaut. Le constat nomme chaque réglage.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Corrigez la valeur dans `config.env` : un nombre là où un nombre est attendu, `true` ou `false` pour un interrupteur. Exécutez ensuite `npm start`.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Corrigez la valeur dans vos valeurs Helm, puis exécutez `helm upgrade`.
:::

### Migration de démarrage

À chaque démarrage de OneUptime, et dans chaque Job de migration sur Kubernetes, ses migrations de démarrage appliquent ce que définit l'environnement, comme le fournisseur LLM de `GLOBAL_LLM_PROVIDER_*`. Une migration qui échoue est sautée pour que OneUptime démarre quand même, et ce qu'elle applique n'a pas été appliqué. Son erreur, sur la page **Migrations** de Santé OneUptime et dans le journal, nomme ce qu'il faut corriger, le plus souvent un réglage. Le constat disparaît une fois que la migration s'exécute sans échouer.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -A 5 "Startup Migration Failed"
```

Corrigez le réglage dans `config.env`, puis exécutez `npm start` : OneUptime exécute ses migrations de démarrage en démarrant.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Corrigez la valeur dans vos valeurs Helm et exécutez `helm upgrade`, ou, quand aucune valeur ne change, redémarrez les pods de l'application : chacun exécute les migrations de démarrage en démarrant.
:::

### Authentification à deux facteurs pour les administrateurs principaux

Un administrateur principal peut changer chaque paramètre de ce serveur et gérer chaque projet et chaque utilisateur : un mot de passe volé suffirait donc pour en prendre le contrôle. Le constat nomme chaque administrateur principal qui se connecte avec un simple mot de passe. Chacun d'eux active l'authentification à deux facteurs sur son propre profil dans le tableau de bord, comme le montre [Activer l'authentification à deux facteurs](/docs/introduction/your-account#activer-lauthentification-à-deux-facteurs). Les administrateurs principaux dont les comptes ont été créés par l'authentification unique sont laissés de côté : leur fournisseur d'identité demande le second facteur.

:::tabs
@tab Docker Compose
`npm run doctor` nomme les administrateurs principaux qu'un mot de passe seul suffit encore à connecter. Relancez-le une fois qu'ils ont activé l'authentification à deux facteurs :

```bash
npm run doctor
```
@tab Kubernetes
`helm test` nomme les administrateurs principaux qu'un mot de passe seul suffit encore à connecter. Relancez-le une fois qu'ils ont activé l'authentification à deux facteurs :

```bash
helm test my-oneuptime --logs
```
:::

### Licence Enterprise

La licence Enterprise a expiré ou n'est pas valide : les fonctionnalités de l'édition Enterprise sont donc restreintes. Ouvrez **Paramètres > Licence** dans l'Admin Dashboard pour la voir, et renouvelez-la ou remplacez-la sur cette page. Les fonctionnalités Community continuent de fonctionner.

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

### Canal de messagerie

Les notifications envoyées par l'un des canaux de messagerie du serveur, comme WhatsApp ou Telegram, échouent, avec l'erreur que nomme le constat. Vérifiez les identifiants du canal sur sa page sous **Paramètres** dans l'Admin Dashboard, et envoyez un message de test depuis cette page.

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

### Canal personnalisé

Les alertes envoyées par l'un des canaux personnalisés du serveur ne passent plus depuis l'heure que nomme le constat. Le **Statut** du canal, sous **Paramètres > Canaux personnalisés** dans l'Admin Dashboard, indique pourquoi : le statut qu'a répondu son service, ou le fait que le service n'a pas répondu à temps, a refusé la connexion, a un nom d'hôte introuvable, ou un certificat TLS que OneUptime refuse. Corrigez le service, puis sélectionnez **Envoyer un test** sur cette page : la prochaine alerte ou le prochain test qui passe efface le constat. Voir [Quand un canal cesse de livrer](/docs/self-hosted/custom-notification-channels#quand-un-canal-cesse-de-livrer).

Pour voir si OneUptime joint le service, interrogez-le depuis le serveur de OneUptime lui-même. N'importe quel statut HTTP, même un statut d'erreur, signifie qu'il le joint ; sinon, l'erreur dit pourquoi :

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

### Slack et Microsoft Teams

Les paramètres des applications Slack et Microsoft Teams sont ceux du serveur : quand l'une cesse de fonctionner, elle cesse de fonctionner dans tous les projets à la fois. Chaque constat indique ce qui ne va pas, avec sa correction, et renvoie au guide de son application : [Slack](/docs/self-hosted/slack-integration#quand-santé-oneuptime-indique-que-lapplication-slack-ne-fonctionne-pas) ou [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#quand-santé-oneuptime-indique-que-lapplication-microsoft-teams-ne-fonctionne-pas). Copiez de nouveau les valeurs depuis la page de votre application Slack sur api.slack.com, ou depuis l'inscription d'application dans le portail Azure, puis définissez-les :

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

Exécutez ensuite `npm start`.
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

Exécutez ensuite `helm upgrade`.
:::

### Les notifications de panne n'atteignent personne

Quand l'e-mail de ce serveur cesse de fonctionner, OneUptime ne peut pas prévenir les administrateurs principaux par e-mail. Il les prévient par push, sur chaque appareil sur lequel ils se sont connectés à l'application OneUptime, ou par SMS, au numéro indiqué dans la carte **Notifications de panne** sous **Paramètres > Notifications > E-mails** dans l'Admin Dashboard. Le constat indique que ni l'un ni l'autre n'atteindrait personne : aucun administrateur principal n'a d'appareil que le push atteint, et aucun numéro ne reçoit de SMS. Connectez-vous à l'application OneUptime en tant qu'administrateur principal, ou indiquez sur cette carte un numéro auquel envoyer des SMS, qui passent par les propres réglages SMS du serveur. Sélectionnez ensuite **Envoyer le test** sur cette carte : il indique ce qu'a donné chaque moyen. Voir [Être prévenu quand l'e-mail ou les sondes s'arrêtent](/docs/emails/email-providers#être-prévenu-quand-le-mail-ou-les-sondes-sarrêtent).

:::tabs
@tab Docker Compose
`npm run doctor` le signale tant que ni le push ni les SMS n'atteindraient un administrateur principal :

```bash
npm run doctor
```
@tab Kubernetes
`helm test` le signale tant que ni le push ni les SMS n'atteindraient un administrateur principal :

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

The server's own mail service reported that too many of the emails the server sent in the last 24 hours bounced for good, or were marked as spam: see [Read bounces and spam complaints](/docs/emails/email-providers#lire-les-rebonds-et-les-plaintes-pour-spam). Mail services review an account whose bounce rate reaches 5% or whose complaint rate passes 0.1%, and Amazon SES may pause one at 10% or 0.5%: then every email the server sends fails. Both rates are on the **Bounces and Spam Complaints** card, on **Settings > Notifications > Emails** in the Admin Dashboard.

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

## Vérifications qui n'ont pas pu s'exécuter

OneUptime signale quand il n'a pas pu lire ce qu'il vérifie, plutôt que de le déclarer sain : les horloges de ses magasins de données, s'il refuse de la télémétrie, ou si `ENCRYPTION_SECRET` est la clé avec laquelle la base de données a été chiffrée. La raison figure dans le journal de l'application, sur une ligne qui nomme `AdminHealth`. Le plus souvent, un magasin de données n'a pas répondu : corrigez d'abord ce constat. Choisissez ensuite **Revérifier**.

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

## Constats qui ont leur propre guide

Ces constats renvoient au guide qui les traite, pour Docker Compose et Kubernetes :

| Constat | Guide |
| --- | --- |
| Migrations de la base de données en échec ou encore en cours, et une mise à niveau qui s'est arrêtée | [Relancer les migrations](/docs/installation/upgrading#run-the-migrations-again) |
| Tâches en arrière-plan, workers des files d'attente, tâches planifiées et propres vérifications de OneUptime | [Quand aucun serveur ne traite les files d'attente](/docs/self-hosted/architecture#quand-aucun-serveur-ne-traite-les-files-dattente) |
| Tâches en arrière-plan qui échouent sans cesse | [Quand des tâches en arrière-plan échouent sans cesse](/docs/self-hosted/architecture#quand-des-tâches-en-arrière-plan-échouent-sans-cesse) |
| Tâches planifiées qui ne s'exécutent pas, échouent sans cesse ou sont sautées | [Quand une tâche planifiée s'arrête ou échoue sans cesse](/docs/self-hosted/architecture#quand-une-tâche-planifiée-sarrête-ou-échoue-sans-cesse) |
| Redémarrages de processus, mémoire, boucle d'événements et processus manquants | [Quand un processus redémarre sans cesse](/docs/self-hosted/architecture#quand-un-processus-redémarre-sans-cesse) |
| Versions mélangées, paramètres qui diffèrent entre les pods, et version d'une sonde globale | [Quand des parties de OneUptime exécutent des versions ou des réglages différents](/docs/self-hosted/architecture#quand-des-parties-de-oneuptime-exécutent-des-versions-ou-des-réglages-différents) |
| Agents Runbook globaux | [Quand un agent Runbook global cesse d'envoyer des heartbeats](/docs/runbooks/agents#quand-un-agent-runbook-global-cesse-denvoyer-des-heartbeats) |
| Insertions refusées par ClickHouse, tables en lecture seule, Keeper et insertions distribuées | [Quand ClickHouse refuse la télémétrie](/docs/self-hosted/clickhouse-disk#quand-clickhouse-refuse-la-télémétrie) |
| Télémétrie au-delà de sa rétention | [Télémétrie au-delà de sa rétention](/docs/self-hosted/clickhouse-disk#télémétrie-au-delà-de-sa-rétention) |
| Disque ClickHouse qui devrait bientôt être plein | [Quand il se remplit](/docs/self-hosted/clickhouse-disk#quand-il-se-remplit) |
| Heartbeat | [Surveiller OneUptime de l'extérieur](/docs/installation/docker-compose#surveiller-oneuptime-de-lextérieur), sur [Kubernetes](/docs/installation/kubernetes#surveiller-oneuptime-de-lextérieur) |
| Pas de réception, et télémétrie perdue | [Quand OneUptime ne reçoit pas de données](/docs/monitor/when-oneuptime-is-not-receiving) |
| Sondes globales en retard, et planification des sondes | [Une sonde est en retard](/docs/probe/custom-probe#une-sonde-est-en-retard) |
| Adresse, et le certificat que l'on y obtient | [Activer HTTPS](/docs/installation/self-hosting-guide#activer-https) |
| DNS et réseau | [Autres connexions sortantes](/docs/self-hosted/private-network-access#autres-connexions-sortantes) |
| Secret de chiffrement | [Quand ENCRYPTION_SECRET ne correspond pas à la base de données](/docs/self-hosted/secrets#quand-encryption_secret-ne-correspond-pas-à-la-base-de-données), et [Renouveler ENCRYPTION_SECRET](/docs/self-hosted/secrets#renouveler-encryption_secret) pour celui que livrait OneUptime |
| Enregistrement des sondes globales | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Clé du cluster | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Mots de passe des datastores | [Mots de passe des magasins de données](/docs/self-hosted/secrets#mots-de-passe-des-magasins-de-données) |
| E-mail entrant | [Configurer OneUptime](/docs/self-hosted/sendgrid-inbound-email#configurer-oneuptime) |
| Callbacks Twilio refusés | [Configurer l'accès réseau](/docs/self-hosted/twilio-integration#3-configurer-laccès-réseau) |
| Callbacks Twilio qui n'atteignent pas ce serveur | [Publier les callbacks depuis un déploiement privé](/docs/self-hosted/twilio-integration#publier-les-callbacks-depuis-un-déploiement-privé) |
| Chart Helm, sur Kubernetes | [Ce dont le chart avertit](/docs/installation/kubernetes#ce-dont-le-chart-avertit) |
| Écritures de télémétrie | [Paramètres dont la valeur par défaut a changé](/docs/installation/upgrading#settings-whose-default-changed) |
| Version, une mise à niveau en cours, et une base de données qu'une version plus récente a migrée | [Mise à niveau](/docs/installation/upgrading) |
| Datastore versions: older than OneUptime runs on, at their end of life, or newer than OneUptime is tested on | [Datastore versions](/docs/installation/upgrading#datastore-versions) |
