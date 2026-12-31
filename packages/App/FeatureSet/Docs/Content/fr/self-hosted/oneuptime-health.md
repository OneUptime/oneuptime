# Santé OneUptime

OneUptime se vérifie lui-même toutes les 5 minutes : ses bases de données, ses tâches en arrière-plan, ses sondes, son adresse et ses réglages. Ce qui demande votre attention est listé en haut de **Santé OneUptime** dans l'Admin Dashboard, du plus grave au moins grave. Sur le serveur, `npm run doctor` avec Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` sur le démarrage rapide autonome, et `helm test` et `diagnose.sh` sur Kubernetes, affichent les mêmes constats. Chaque constat renvoie à sa section sur cette page, ou au guide qui le traite en entier.

:::cards
- [Avant de commencer](#avant-de-commencer): Où les constats sont listés, et les commandes qu'utilise cette page.
- [Magasins de données qui ne répondent pas](#magasins-de-données-qui-ne-répondent-pas): PostgreSQL, ClickHouse et Valkey.
- [Santé de PostgreSQL](#santé-de-postgresql): Connexions, pool de OneUptime, attentes de verrous, transactions longues, gonflement des tables, âge des ID de transaction, disque et slots de réplication, réplica en lecture, pooler et certificat TLS de PostgreSQL.
- [Santé de Valkey](#santé-de-valkey): Sa politique d'éviction, sa mémoire, ses connexions et son enregistrement sur disque.
- [Santé de ClickHouse](#santé-de-clickhouse): Insertions refusées, mutations, parties, son disque et son schéma.
- [Télémétrie et horloges](#télémétrie-et-horloges): Télémétrie refusée, et horloges en désaccord.
- [Sondes](#sondes): Regroupement par lots, pings, navigateur synthétique et réplicas.
- [Adresse et certificats](#adresse-et-certificats): Adresses des visiteurs, mises à jour en direct, le proxy devant OneUptime, TLS et votre propre autorité de certification.
- [Réglages, licence et messagerie](#réglages-licence-et-messagerie): Variables d'environnement, migrations de démarrage, authentification à deux facteurs des administrateurs principaux, licence Enterprise, canaux de messagerie et canaux personnalisés, et Slack et Microsoft Teams.
- [Vu depuis l'hôte et le cluster](#vu-depuis-lhôte-et-le-cluster): Ce que le doctor planifié a trouvé sur le serveur ou dans le cluster, et quand ses rapports cessent.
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
npm run logs -- app
```
@tab Démarrage rapide autonome
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Lancez-les à côté de `compose.quickstart.yml`. Le doctor tourne sur l'image de OneUptime lui-même, il n'a donc besoin ni du dépôt ni de Node.js : voir [Démarrage rapide autonome](/docs/installation/docker-compose#démarrage-rapide-autonome-sans-clonage-sans-nodejs).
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

Quand le constat indique que le disque de PostgreSQL est plein, voir [Disque PostgreSQL](#disque-postgresql). Quand il indique que le pool de OneUptime est plein alors que PostgreSQL répond, PostgreSQL tourne : voir [Pool de connexions PostgreSQL](#pool-de-connexions-postgresql).

:::tabs
@tab Docker Compose
Voyez s'il tourne, et lisez pourquoi il s'est arrêté :

```bash
npm run ps
npm run logs -- postgres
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

ClickHouse contient les journaux, les métriques, les traces et les résultats des moniteurs. Tant qu'il ne répond pas, rien de tout cela n'est enregistré. Les moniteurs de journaux, de métriques et de traces l'attendent. Tous les autres moniteurs, les incidents et les alertes d'astreinte continuent. OneUptime démarre aussi sans lui et l'utilise dès qu'il répond. Les causes habituelles : son conteneur ou son pod s'est arrêté, son disque est plein, ou il a manqué de mémoire.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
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

Valkey contient le cache de OneUptime, ses compteurs de limites de débit et ses verrous, et transmet les mises à jour en direct. Tant qu'il ne répond pas, les mises à jour en direct s'arrêtent et personne ne peut se connecter, car les tentatives ne peuvent pas être comptées. Les moniteurs, les alertes d'astreinte et les autres tâches en arrière-plan continuent. OneUptime démarre aussi sans lui et l'utilise dès qu'il répond. Les causes habituelles : son conteneur ou son pod s'est arrêté, il a manqué de mémoire, ou le mot de passe avec lequel OneUptime se connecte n'est pas celui de Valkey.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

La dernière commande répond `PONG` quand Valkey fonctionne. Exécutez `npm start` pour le redémarrer. Avec votre propre Valkey, vérifiez que `VALKEY_HOST` dans `config.env` le nomme, et que le serveur peut l'atteindre.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` dans `kubectl describe pod` : augmentez `valkey.master.resources.limits.memory`, puis exécutez `helm upgrade`.
:::

## Santé de PostgreSQL

### Connexions PostgreSQL

PostgreSQL approche de `max_connections`. Une fois toutes les connexions prises, il refuse les nouvelles, et les requêtes et les tâches en arrière-plan échouent.

Santé OneUptime compte chaque connexion par rapport à ce que le rôle de OneUptime peut ouvrir, et en juge selon une seule règle dans ses constats, sur **Santé > Capacité** et dans ses e-mails, ainsi que dans les notifications de panne. À partir de 80 %, cela mérite un coup d'œil : Capacité indique que les connexions approchent de leur limite et envoie un e-mail aux administrateurs principaux. À partir de 90 %, c'est un point à corriger : l'e-mail de Capacité est marqué critique, et une notification de panne part. La notification indique que c'est terminé une fois le compte revenu sous 80 %.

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

### Pool de connexions PostgreSQL

Chaque processus de OneUptime ouvre au plus un nombre fixé de connexions à PostgreSQL, son pool : 50 par défaut. Le pool était plein au début et à la fin de la vérification, et des requêtes ont attendu une connexion. Une requête qui attend trop longtemps échoue. La cause habituelle est des requêtes lentes ou bloquées qui gardent leurs connexions : **Attentes de verrous PostgreSQL** et **Transactions longues PostgreSQL** nomment les sessions qui les bloquent, corrigez donc celles-ci d'abord. Quand les requêtes d'un processus attendent jusqu'à échouer, son constat **PostgreSQL** indique que le pool est plein alors que PostgreSQL répond, et cette correction vaut aussi pour lui.

:::tabs
@tab Docker Compose
Voyez quels conteneurs détiennent des connexions, dans quel état, et les requêtes qui tournent depuis le plus longtemps :

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Si OneUptime a besoin de plus de connexions, définissez dans `config.env` un `DATABASE_MAX_OPEN_CONNECTIONS` supérieur à 50, sa valeur par défaut, en veillant à ce que les pools de tous les conteneurs tiennent dans le `max_connections` de PostgreSQL (`POSTGRES_MAX_CONNECTIONS`). Exécutez ensuite `npm start`.
@tab Kubernetes
Voyez quels pods détiennent des connexions, dans quel état, et les requêtes qui tournent depuis le plus longtemps :

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Si OneUptime a besoin de plus de connexions, augmentez `deployment.databaseMaxOpenConnections` dans vos valeurs Helm, ou le `databaseMaxOpenConnections` propre à un composant, en veillant à ce que les pools de tous les pods tiennent dans le `max_connections` de PostgreSQL. Exécutez ensuite `helm upgrade`.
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

### Transactions longues PostgreSQL

Une transaction est ouverte depuis plus d'une heure : le vacuum ne peut donc pas supprimer les lignes qu'elle peut encore voir, les tables et leurs index grossissent, et les requêtes ralentissent. Les propres sessions de OneUptime ne peuvent pas en garder une ouverte aussi longtemps. Un autre client de sa base de données le peut : un `psql` laissé ouvert après `BEGIN`, un long `pg_dump`, un outil de reporting, une transaction préparée que personne n'a validée, ou un slot de réplication dont le standby ou le consommateur a pris du retard. Le constat nomme lequel : la session, avec son ID de processus ; la transaction préparée, avec son gid ; ou le slot de réplication. Au-delà de 6 heures, ou dès qu'elle retient le vacuum de plus de 100 millions d'ID de transaction, c'est un point à corriger. Laissez une sauvegarde ou une restauration se terminer, sauf si elle est bloquée, et ne mettez jamais fin à une session qui exécute une migration de OneUptime : une migration interrompue à mi-chemin recommence au démarrage suivant.

:::tabs
@tab Docker Compose
Listez les transactions ouvertes depuis le plus longtemps, et les transactions préparées :

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Mettez fin à la session que nomme le constat avec son ID de processus, ce qui annule sa transaction. Validez ou annulez une transaction préparée avec son gid, comme le ferait l'application qui l'a préparée :

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Supprimez un slot de réplication dont le standby ou le consommateur a disparu, comme le montre [Slot de réplication PostgreSQL](#slot-de-réplication-postgresql).
@tab Kubernetes
Listez les transactions ouvertes depuis le plus longtemps, et les transactions préparées :

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Mettez fin à la session que nomme le constat avec son ID de processus, ce qui annule sa transaction. Validez ou annulez une transaction préparée avec son gid, comme le ferait l'application qui l'a préparée :

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Supprimez un slot de réplication dont le standby ou le consommateur a disparu, comme le montre [Slot de réplication PostgreSQL](#slot-de-réplication-postgresql).
:::

### Gonflement des tables PostgreSQL

Une table contient plus d'un million de lignes mortes, soit plus d'un cinquième de ses lignes vivantes, et le vacuum ne l'a pas nettoyée depuis un jour. Les lignes mortes sont ce que laissent les mises à jour et les suppressions jusqu'à ce que le vacuum les supprime : d'ici là, la table et ses index grossissent, et les requêtes qui la lisent ralentissent. Quand quelque chose retient le vacuum, le constat le nomme : mettez-y fin d'abord, comme le montre [Transactions longues PostgreSQL](#transactions-longues-postgresql), car le vacuum ne peut pas supprimer une ligne encore retenue.

:::tabs
@tab Docker Compose
Voyez les tables qui ont le plus de lignes mortes, quand chacune a reçu son dernier vacuum, et si l'autovacuum est activé :

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Lancez un vacuum sur la table que nomme le constat :

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Si cela se reproduit, vérifiez que l'autovacuum est activé, pour PostgreSQL et pour cette table.
@tab Kubernetes
Voyez les tables qui ont le plus de lignes mortes, quand chacune a reçu son dernier vacuum, et si l'autovacuum est activé :

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Lancez un vacuum sur la table que nomme le constat :

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Si cela se reproduit, vérifiez que l'autovacuum est activé, pour PostgreSQL et pour cette table.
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

### Disque PostgreSQL

Le volume de PostgreSQL se remplit, ou PostgreSQL a refusé une écriture parce que son disque est plein. Chaque incident, alerte, changement de statut de moniteur et événement d'astreinte est enregistré dans PostgreSQL. Une fois son disque plein, il refuse toute écriture, et il s'arrête dès qu'il ne peut plus écrire son WAL : OneUptime s'arrête avec lui. OneUptime rapporte toutes les bases de données et le WAL à la taille du volume : cela mérite un coup d'œil à partir de 80 % d'utilisation, et c'est un point à corriger à partir de 90 %. **Santé > Capacité** envoie aussi un e-mail aux administrateurs principaux. Une écriture refusée est signalée pendant 10 minutes après la dernière, sur toute installation. Quand un slot de réplication que rien n'utilise garde du WAL sur le volume, le constat le nomme : voir [Slot de réplication PostgreSQL](#slot-de-réplication-postgresql).

:::tabs
@tab Docker Compose
Le PostgreSQL intégré garde ses données dans le volume `postgres`, sur le propre disque du serveur, que surveille déjà le constat **Disque ClickHouse**. Voyez à quel point le disque est plein, et ce qui prend la place :

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Libérez de la place sur le disque du serveur, ou agrandissez-le. Quand PostgreSQL a son propre disque, définissez `POSTGRES_VOLUME_SIZE_BYTES` dans `config.env` à sa taille (`500G`, `500Gi`, ou en octets) et exécutez `npm start`, pour que OneUptime puisse dire à quel point il est plein. Redéfinissez-le quand vous agrandissez le disque.
@tab Kubernetes
Le chart indique à OneUptime la taille du volume de PostgreSQL : `postgresql.primary.persistence.size` (25Gi par défaut), ou `postgresOperator.cnpg.persistence.size` avec CloudNativePG. Pour un PostgreSQL à vous, définissez `externalPostgres.volumeSize` à la taille de son disque. Voyez à quel point le volume est plein, et si sa StorageClass peut l'agrandir :

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Augmentez la taille dans vos valeurs Helm et exécutez `helm upgrade` : le volume s'agrandit sur place quand sa StorageClass permet l'extension de volume. Agrandissez le disque de votre propre PostgreSQL là où il tourne, puis définissez `externalPostgres.volumeSize` à sa nouvelle taille.

Un stockage comme `local-path`, qu'utilise k3s, `hostPath` ou NFS ne limite pas un volume à sa taille : le `df` ci-dessus montre alors le disque qui est dessous, avec plus de place que n'en compte le constat. Indiquez à OneUptime la taille de ce disque avec `extraEnv` dans vos valeurs Helm, exécutez `helm upgrade`, et redéfinissez-la quand vous agrandissez le disque :

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

Quand ClickHouse garde aussi ses données sur ce disque, le constat **Disque ClickHouse** surveille le disque entier.
:::

### Slot de réplication PostgreSQL

Un slot de réplication garde chaque segment de WAL que son standby ou son consommateur n'a pas encore reçu. Quand plus rien n'utilise le slot, comme un standby qui a été retiré ou un outil de sauvegarde ou de capture des changements de données qui s'est arrêté, il les garde pour de bon, et le disque de PostgreSQL se remplit. Le constat nomme un slot que rien n'utilise et qui garde plus de 1 Go de WAL, et en fait un point à corriger au-delà de 10 Go ou d'un cinquième du volume. Ne le supprimez que lorsque plus rien n'en a besoin. Si un standby ou un outil en a encore besoin, remettez-le en marche pour qu'il rattrape son retard.

:::tabs
@tab Docker Compose
Listez les slots, si quelque chose utilise chacun d'eux, et le WAL que chacun garde :

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Supprimez le slot que nomme le constat :

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Listez les slots, si quelque chose utilise chacun d'eux, et le WAL que chacun garde :

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Supprimez le slot que nomme le constat :

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avec votre propre PostgreSQL, exécutez les mêmes instructions avec votre propre client.
:::

### Réplica en lecture PostgreSQL

OneUptime envoie les requêtes en lecture seule à un réplica en lecture, et ce réplica ne répond pas : elles vont donc à la base principale à la place. Rien n'est perdu, mais la base principale fait tout le travail.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` et `DATABASE_READ_REPLICA_PORT` dans `config.env` nomment le réplica. Voyez leur valeur, et pourquoi l'application n'a pas pu le joindre :

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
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

Si `DATABASE_LOCK_TIMEOUT_MS` et `DATABASE_DISABLE_JIT` sont définis, OneUptime demande `lock_timeout` et `jit=off` à PostgreSQL quand il se connecte. Un pooler de connexions placé devant PostgreSQL, comme votre propre PgBouncer, les a supprimés : une requête peut donc attendre un verrou sans fin.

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
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
Voyez ce que l'application reçoit de vos valeurs :

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Définissez `externalPostgres.ssl.verify: true`, avec l'AC qui a signé le certificat de PostgreSQL dans `externalPostgres.ssl.ca`, sauf si c'est une AC publique, et exécutez `helm upgrade`. Quand le certificat ne passe pas la vérification, OneUptime ne se connecte pas, et l'application et le Job de migration journalisent pourquoi :

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Santé de Valkey

### Politique d'éviction Valkey

Valkey supprime des clés pour faire de la place quand sa `maxmemory-policy` n'est pas `noeviction`. Les verrous et les compteurs de OneUptime vivent dans Valkey : il peut donc supprimer un verrou ou un compteur sans rien dire.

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

Valkey approche de sa `maxmemory`, ou n'en a pas. Une fois plein, il refuse les écritures : personne ne peut plus se connecter, et la télémétrie est refusée.

Santé OneUptime en juge selon une seule règle dans ses constats, sur **Santé > Capacité** et dans ses e-mails, ainsi que dans les notifications de panne. À partir de 70 % de `maxmemory`, cela mérite un coup d'œil : Capacité indique que Valkey approche de sa limite et envoie un e-mail aux administrateurs principaux. À partir de 85 %, c'est un point à corriger : OneUptime y refuse la télémétrie (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, qui, réglé plus bas, est un point à corriger dès son propre seuil), l'e-mail de Capacité est marqué critique, et une notification de panne part. La notification indique que c'est terminé une fois Valkey revenu sous 70 %. Un Valkey sans `maxmemory` mérite aussi un coup d'œil : il grossit jusqu'à ce que son serveur manque de mémoire, et il est alors tué.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Augmentez `VALKEY_MAX_MEMORY` dans `config.env` (`2gb` si vide), puis exécutez `npm start`. OneUptime n'y conserve ni télémétrie ni tâches en arrière-plan : trouvez donc ce qui le remplit, par exemple un autre programme qui utilise le même Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Augmentez `valkey.master.resources.limits.memory` (la `maxmemory` de Valkey en est une part), ou définissez `valkey.maxmemory`. Exécutez ensuite `helm upgrade`.
:::

### Évictions de clés Valkey

Valkey a supprimé des clés pour faire de la place, et avec elles des compteurs de limite de débit, des verrous ou des données en cache. Cela arrive quand la politique d'éviction n'est pas `noeviction` et que la mémoire est pleine. Corrigez les deux, comme dans [Politique d'éviction Valkey](#politique-déviction-valkey) et [Mémoire Valkey](#mémoire-valkey).

Valkey compte les clés qu'il a évincées depuis son démarrage. Santé OneUptime vous indique combien il en a évincé au cours des 30 dernières minutes, avec le compte depuis son démarrage : toutes les quelques minutes, elle garde dans Valkey un relevé de ses compteurs, et les compare. Une demi-heure après la dernière éviction, le constat disparaît, tout comme la notification de panne, sans redémarrage de Valkey. Sans relevé antérieur, un compte sur un Valkey démarré il y a moins d'une heure compte comme récent ; celui d'un Valkey qui tourne depuis plus longtemps n'est pas signalé, car OneUptime ne peut pas savoir quand c'est arrivé.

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

Valkey a refusé des connexions parce qu'il a atteint `maxclients`. Chaque connexion de l'application ou d'un worker compte.

Comme pour les clés évincées, Santé OneUptime vous indique combien il en a refusé au cours des 30 dernières minutes, et le constat disparaît une demi-heure après le dernier refus. À partir de 100 sur cette durée, c'est un point à corriger.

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
npm run logs -- valkey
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

### Valkey a redémarré

Valkey a redémarré au cours du dernier jour : son conteneur ou son pod a été redémarré, arrêté à cause de sa mémoire ou déplacé vers un autre nœud, ou son serveur a redémarré. Par défaut, Valkey ne garde rien sur le disque, il revient donc vide. Aucune tâche en file n'est perdue, car les files de OneUptime sont dans PostgreSQL. Les caches, les compteurs de limites de débit et les verrous que Valkey contenait, OneUptime les recrée au fil de l'eau : il reste à trouver pourquoi il a redémarré.

Valkey peut conserver ce qu'il contient après un redémarrage, mais cela a un coût : il écrit chaque modification sur le disque, dans un fichier en ajout seul synchronisé chaque seconde, ce qui occupe de l'espace disque et ajoute un peu de latence sur un disque lent. Sur Kubernetes, sa limite de mémoire est aussi plus basse, pour laisser la place de réécrire le fichier.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

Pour conserver ce que Valkey contient après un redémarrage, définissez `VALKEY_APPEND_ONLY=yes` dans `config.env`, puis lancez `npm start`. Valkey redémarre une fois pour l'activer, et ce redémarrage ne conserve pas ce qu'il contenait.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

Pour conserver ce que Valkey contient après un redémarrage, définissez `valkey.master.persistence.enabled: true`, sur un disque rapide, puis lancez `helm upgrade`. Kubernetes ne laisse pas une mise à niveau ajouter un volume au StatefulSet de Valkey : avant cela, supprimez donc le StatefulSet en laissant tourner son pod : `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## Santé de ClickHouse

### Contre-pression d'insertion ClickHouse

ClickHouse refuse des insertions : OneUptime retient donc la télémétrie et ses workers attendent. Les causes habituelles : son disque est presque plein, les fusions sont en retard ([Parties actives ClickHouse](#parties-actives-clickhouse)), ou trop d'insertions s'exécutent à la fois.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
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

OneUptime regroupe déjà les insertions de télémétrie par lots. Faites des lots plus gros et moins nombreux : mettez `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` dans `config.env`, puis exécutez `npm start`. Les insertions s'exécutent alors l'une après l'autre, chacune avec ce qui est arrivé entre-temps, et la nouvelle télémétrie apparaît une ou deux secondes plus tard. Donnez plus de CPU au serveur si les fusions prennent encore du retard.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime regroupe déjà les insertions de télémétrie par lots. Faites des lots plus gros et moins nombreux quand un seul pod reçoit la télémétrie : mettez `app.telemetryFanInMaxConcurrentInserts` à `1` (de même sous `worker` avec `worker.enabled`). Les insertions s'exécutent alors l'une après l'autre, chacune avec ce qui est arrivé entre-temps, et la nouvelle télémétrie apparaît une ou deux secondes plus tard. Avec plusieurs de ces pods, laissez-le à `4` : ClickHouse regroupe lui-même leurs insertions, et un nombre plus bas peut créer plus de parties. Donnez plus de CPU à ClickHouse avec `clickhouse.resources`. Exécutez ensuite `helm upgrade`.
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
npm run logs -- app | grep "ClickHouse schema sync"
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

OneUptime refuse la télémétrie qu'il ne peut pas suivre, et demande aux émetteurs de réessayer plus tard. Il refuse la télémétrie de tous les projets tant que Valkey utilise plus de `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` de sa mémoire. Le tampon où la télémétrie attend ClickHouse a ses propres limites : voir [Tampon de télémétrie presque plein](#tampon-de-télémétrie-presque-plein). Les moniteurs continuent leurs vérifications dans les deux cas.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

Pour tous les projets : donnez plus de mémoire à Valkey avec `VALKEY_MAX_MEMORY` dans `config.env`. OneUptime n'y conserve ni télémétrie ni tâches en arrière-plan : trouvez donc ce qui le remplit, par exemple un autre programme qui utilise le même Valkey. Pour un seul projet : définissez ses budgets sur sa page **Budgets d'ingestion**. Exécutez ensuite `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

Pour tous les projets : augmentez `valkey.master.resources.limits.memory`. OneUptime n'y conserve ni télémétrie ni tâches en arrière-plan : trouvez donc ce qui le remplit, par exemple un autre programme qui utilise le même Valkey. Pour un seul projet : définissez ses budgets sur sa page **Budgets d'ingestion**. Exécutez ensuite `helm upgrade`.
:::

### Tampon de télémétrie presque plein

Chaque processus OneUptime qui reçoit de la télémétrie la garde dans un tampon sur son propre disque jusqu'à ce que ClickHouse la stocke. Quand ClickHouse stocke la télémétrie plus lentement qu'elle n'arrive, le tampon se remplit : à partir de 85 %, le processus refuse la télémétrie de tous les projets jusqu'à ce que le tampon repasse sous 68 %, et à partir de la moitié, il refuse la télémétrie d'un projet qui occupe la moitié du tampon ou plus. Les émetteurs sont invités à réessayer plus tard. Les moniteurs continuent leurs vérifications dans les deux cas.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrigez d'abord ce qui ralentit ClickHouse : [Contre-pression d'insertion ClickHouse](#contre-pression-dinsertion-clickhouse) et [Disque ClickHouse](#disque-clickhouse) expliquent comment. Pour un projet qui occupe l'essentiel du tampon : définissez ses budgets sur sa page **Budgets d'ingestion**. Pour que le tampon contienne davantage pendant que ClickHouse rattrape son retard, augmentez `TELEMETRY_FANIN_MAX_PENDING_BYTES` dans `config.env` : le tampon peut atteindre quatre fois cette valeur sur le disque. Exécutez ensuite `npm start`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrigez d'abord ce qui ralentit ClickHouse : [Contre-pression d'insertion ClickHouse](#contre-pression-dinsertion-clickhouse) et [Disque ClickHouse](#disque-clickhouse) expliquent comment. Pour un projet qui occupe l'essentiel du tampon : définissez ses budgets sur sa page **Budgets d'ingestion**. Chaque pod de l'app a son propre tampon : pour qu'il contienne davantage pendant que ClickHouse rattrape son retard, augmentez `app.telemetryFanInMaxPendingBytes` ; le tampon peut atteindre quatre fois cette valeur sur le disque du pod. Exécutez ensuite `helm upgrade`.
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
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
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

Voir [Ce qu'il faut à une sonde pour pinguer](/docs/probe/custom-probe#ce-quil-faut-à-une-sonde-pour-pinguer).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

Les sondes `probe-1` et `probe-2` de OneUptime reçoivent `NET_RAW`. Si le constat nomme `no-new-privileges`, vos fichiers Compose sont plus anciens que l'image de la sonde : exécutez `npm run update`, qui met les deux à la même version. Une sonde que vous exécutez vous-même : ajoutez `--cap-add NET_RAW` à son `docker run`, ou `cap_add: [NET_RAW]` à son service Compose.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Le chart définit le sysctl `net.ipv4.ping_group_range` à `0 2147483647` pour les pods de ses sondes : elles envoient ainsi leurs pings sans la capacité `NET_RAW`. Si une sonde n'y arrive toujours pas, ajoutez ce sysctl à `probes.<name>.podSecurityContext.sysctls` dans vos valeurs Helm : une liste que vous y définissez remplace celle du chart.
:::

### Navigateur synthétique de la sonde

La sonde ne peut pas exécuter de vérifications synthétiques dans le navigateur, car aucun `browser-runner` ne lui répond. Les navigateurs tournent dans un second conteneur à côté de la sonde. Le constat dit ce que la sonde a trouvé, et un moniteur synthétique qu'aucune autre sonde ne vérifie n'est pas vérifié tant qu'il ne répond pas.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` démarre `browser-runner` à côté de `probe-1` : exécutez-le quand la liste n'en a pas. Quand son journal dit que le port 4100 est déjà utilisé, mettez dans `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT`, dans `config.env`, un port libre, puis exécutez `npm start`. Une sonde que vous exécutez vous-même, ou `probe-2`, a besoin du sien : voir [Exécuter des moniteurs synthétiques](/docs/probe/custom-probe#exécuter-des-moniteurs-synthétiques).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

Le chart exécute `browser-runner` dans le pod de chaque sonde. Quand le pod n'a pas ce conteneur, `probes.<name>.browserRunner.enabled` vaut `false` dans vos valeurs Helm : mettez-le sur `true`, puis exécutez `helm upgrade`. Une sonde que vous exécutez vous-même a besoin du sien : voir [Exécuter des moniteurs synthétiques](/docs/probe/custom-probe#exécuter-des-moniteurs-synthétiques).
:::

Une sonde antérieure à la version 18.8 exécute elle-même les navigateurs. Mettez-la à jour, ou donnez-lui Chromium et au moins 512 Mio de `/dev/shm`.

### Santé des réplicas de sonde

Des copies d'une sonde sont en difficulté : leurs moniteurs sont donc vérifiés en retard, ou pas du tout. Chaque type de difficulté est un constat à part : il nomme les copies par leur nom d'hôte, et le réglage à modifier pour ce type. Sous **Réplicas de sonde**, sur la page **Sondes globales** de Santé OneUptime, chaque copie de chaque sonde connectée est listée avec son nom d'hôte, sa version, le moment de son dernier rapport et ce qui ne va pas chez elle.

- **Résultats perdus** : la sonde n'a pas pu remettre des résultats de vérification à OneUptime. OneUptime redémarrait ou était injoignable, ou a répondu qu'il était occupé pendant que sa file d'attente était pleine, et le journal de la sonde dit lequel. Aucun réglage de la sonde ne les fait revenir : corrigez la cause, puis redémarrez la sonde, car le compte court depuis son démarrage.
- **Vérifications synthétiques en attente** : elle a plus de vérifications synthétiques qu'elle n'en exécute à la fois. Laissez-la en exécuter davantage, et donnez-lui la mémoire nécessaire : jusqu'à 1,5 Gio chacune.
- **Interrogations d'équipements en attente** : elle interroge à la fois autant d'équipements réseau que sa limite le permet. Laissez-la en interroger davantage, et donnez-lui le CPU en conséquence.
- **Manque de CPU** : elle se bloque, si bien que ses vérifications peuvent expirer et leurs moniteurs sembler hors service. Donnez-lui plus de CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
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

- Vérifications synthétiques en attente : augmentez `probes.<name>.syntheticMonitorMaxConcurrency`, et `probes.<name>.browserRunner.resources.limits.memory` en conséquence, environ 1,5 Gio pour chacune. La sonde en exécute à la fois autant que sa limite de mémoire le permet, jusqu'à 4 : tant que la limite la restreint à moins, augmentez la limite.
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
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Activez la synchronisation de l'heure sur le nœud dont l'horloge est décalée.
:::

### Accès à Internet de la sonde

Une sonde globale a joint Internet, puis en a perdu l'accès. À son démarrage, puis toutes les dix minutes, elle interroge des sites bien connus en HTTPS, à travers ses propres réglages de proxy, et depuis l'heure que nomme le constat, elle n'en a joint aucun. Jusqu'à ce qu'elle les joigne de nouveau, elle retient les résultats de ses vérifications échouées d'adresses publiques, si bien que leurs moniteurs gardent leur statut au lieu d'ouvrir chacun un incident, et elle transmet toujours ses vérifications d'adresses privées. Une exécution de **Tester le moniteur** n'est jamais retenue. Rétablissez l'accès de la sonde à Internet : ses règles de pare-feu, son proxy (`HTTP_PROXY`, `HTTPS_PROXY`), son résolveur DNS et sa passerelle NAT. Une sonde qui n'a joint aucun de ces sites depuis son démarrage est considérée comme isolée (air-gapped), et transmet ses vérifications échouées comme avant. Une sonde que vous exécutez vous-même les transmet toutes avec `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Pour signaler chaque vérification échouée d'une adresse publique au lieu de la retenir pendant qu'une sonde globale est hors ligne, définissez `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` dans `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` pour `probe-2`) et lancez `npm start` avec Docker Compose, ou définissez `probes.<name>.holdResultsWhenOffline: false` dans vos valeurs Helm et lancez `helm upgrade` sur Kubernetes. Dans un réseau volontairement tenu à l'écart d'Internet, désactivez la vérification elle-même aux mêmes endroits, avec `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` ou `probes.<name>.internetAccessCheckEnabled: false` : la sonde n'interroge alors aucun de ces sites, et ce constat n'apparaît pas pour elle.

Le journal de la sonde indique quand elle a perdu son accès, pourquoi, et quand elle a de nouveau joint Internet :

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

### Accord des sondes

Une sonde globale a vu échouer la plupart de ses vérifications de moniteurs que d'autres sondes ont vus fonctionner au cours des 10 dernières minutes : le chemin entre cette sonde et ces moniteurs est donc plus probablement en cause que les moniteurs eux-mêmes. Seuls les moniteurs que vérifient deux sondes ou plus sont comptés. Comparez ce que cette sonde peut joindre avec ce que peuvent joindre les autres sondes : ses règles de pare-feu, son proxy, son résolveur DNS et ses routes vers les adresses de ces moniteurs. Son journal indique pourquoi chaque vérification a échoué :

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

### Une sonde globale a cessé de se signaler

Une sonde globale ne s'est pas signalée depuis le moment que nomme le constat, alors qu'une autre sonde globale se signale encore. Ses moniteurs ne sont vérifiés que par leurs autres sondes, et un moniteur qu'aucune autre sonde ne vérifie n'est plus vérifié du tout : le constat dit combien il y en a de chaque sorte. Les causes habituelles : son conteneur ou son pod s'est arrêté ou redémarre sans cesse, elle ne peut pas joindre l'adresse de OneUptime, ou le serveur ne connaît plus sa clé. Si vous ne la faites plus tourner, déplacez ses moniteurs vers une autre sonde globale avec **Déplacer les moniteurs** sous **Paramètres > Sondes globales**, puis supprimez-la à cet endroit.

:::tabs
@tab Docker Compose
Voyez si elle tourne, et lisez pourquoi elle s'est arrêtée :

```bash
npm run ps
npm run logs -- probe-1
```

Exécutez ensuite `npm start` pour la redémarrer. Pour la seconde sonde, utilisez `probe-2`.
@tab Kubernetes
Voyez si elle tourne, et lisez pourquoi elle s'est arrêtée :

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Redémarrez-la ensuite avec `kubectl rollout restart deploy/my-oneuptime-probe-one`. Chaque sonde des `probes` des valeurs Helm tourne sous le nom `my-oneuptime-probe-<key>`.
:::

## Adresse et certificats

**Réseau et domaines**, sous **Santé OneUptime** dans l'Admin Dashboard, montre sur une seule page ce que vérifie cette section, avec la correction de chaque point qui échoue : votre adresse ouverte comme les visiteurs l'ouvrent (son nom, le nom d'hôte et le HTTPS avec lesquels elle atteint OneUptime, les WebSockets, les requêtes de 50 Mo, l'OTLP via gRPC, HSTS et le certificat que l'on obtient), la façon dont OneUptime distingue les adresses des visiteurs, combien de domaines personnalisés ont les projets, combien de leurs certificats ne se renouvellent pas ou expirent, et pourquoi, et chaque service extérieur au serveur qu'utilisent ses réglages, joint directement ou à travers votre proxy sortant. Elle n'interroge que les hôtes que nomment vos réglages. Elle compte les domaines personnalisés sans en nommer aucun : chacun appartient à son projet, dont la **Santé de la configuration** dit ce qui ne va pas. Ouvrir la page montre ce que les vérifications ont trouvé la dernière fois, et les exécute quand aucune ne s'est exécutée au cours de la dernière journée ; **Relancer** les exécute maintenant. **Copier pour le support** copie le tout, et le paquet de support contient la même chose dans `networkAndDomains`.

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

`TRUSTED_PROXY_HOPS=2` compte votre proxy et l'ingress de OneUptime : ajoutez-en un pour chaque proxy supplémentaire qui ajoute à `X-Forwarded-For`, comme un CDN. Exécutez ensuite `npm start`. Avec le proxy sur une autre machine, ne laissez que le proxy joindre les ports 80 et 443, avec votre pare-feu. [Utiliser votre propre reverse proxy](/docs/installation/docker-compose#utiliser-votre-propre-reverse-proxy) donne chaque étape. Un équilibreur de charge qui termine lui-même chaque connexion, comme celui de DigitalOcean ou de Hetzner, n'ajoute aucun `X-Forwarded-For` : faites-lui envoyer le protocole PROXY, et définissez `INGRESS_PROXY_PROTOCOL=true` avec ses adresses dans `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, comme le montre [Derrière un équilibreur de charge qui envoie le protocole PROXY](/docs/installation/docker-compose#derrière-un-équilibreur-de-charge-qui-envoie-le-protocole-proxy).
@tab Kubernetes
Avec le Service de la passerelle du chart en `LoadBalancer` ou en `NodePort`, gardez l'adresse de chaque visiteur jusqu'à la passerelle. Définissez ceci dans vos valeurs Helm, puis exécutez `helm upgrade` :

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Derrière votre propre contrôleur d'ingress (`ingress.enabled`), définissez plutôt `externalTrafficPolicy: Local` sur le Service du contrôleur lui-même. Le chart rend le Service de la passerelle interne, pour que le contrôleur soit la seule voie d'entrée, et définit `trustedProxyHops` selon la classe du contrôleur.

Un équilibreur de charge qui termine lui-même la connexion, comme un AWS Classic Load Balancer, présente sa propre adresse quelle que soit la politique : faites-lui envoyer le protocole PROXY, et définissez `nginx.proxyProtocol.enabled: true` avec ses adresses dans `nginx.proxyProtocol.trustedAddresses`, comme le montre [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) dans le guide du chart ; ou placez devant un contrôleur d'ingress qui lit le protocole PROXY, et faites entrer les personnes par l'Ingress du chart. N'augmentez pas `trustedProxyHops` pour compenser une adresse partagée : au-delà des proxys par lesquels un visiteur passe réellement, il lit une entrée que le visiteur écrit lui-même.
:::

### Mises à jour en direct

Les pages se mettent à jour d'elles-mêmes par une connexion à `/realtime/socket`. Un proxy devant OneUptime qui ne transmet pas les en-têtes `Upgrade` et `Connection` arrête les WebSockets ; un proxy qui ferme les connexions qui restent ouvertes les coupe ; un proxy qui répartit les requêtes de long-polling d'une page entre plusieurs serveurs d'application casse la solution de repli. Quand aucune des connexions d'une journée entière n'a eu de WebSocket, OneUptime indique qu'un proxy devant lui bloque les WebSockets, avec la correction pour le proxy que [la vérification de l'adresse](#le-proxy-devant-oneuptime) a nommé en dernier ; une seule connexion WebSocket efface ce constat.

:::tabs
@tab Docker Compose
Votre proxy doit transmettre les en-têtes `Upgrade` et `Connection` pour `/realtime/socket`, et garder les connexions ouvertes plus d'une minute. [Configurer le proxy](/docs/installation/docker-compose#configurer-le-proxy) donne les réglages pour Caddy, NGINX et Traefik.
@tab Kubernetes
La passerelle de OneUptime transmet les WebSockets. Derrière votre propre contrôleur d'ingress, réglez ses délais de lecture et d'envoi au-delà d'une minute, et laissez-le transmettre les WebSockets : voir [Les mises à jour en direct n'atteignent pas le navigateur](/docs/installation/kubernetes#les-mises-à-jour-en-direct-natteignent-pas-le-navigateur).
:::

### Le proxy devant OneUptime

`npm run doctor` et `diagnose.sh` font ouvrir à OneUptime l'adresse que les gens ouvrent, à travers ce qui se trouve devant lui, comme le font les navigateurs et les exportateurs. Chaque chose qui ne passe pas est un constat, avec la ligne à changer dans le proxy qui a répondu :

- **Le nom d'hôte.** OneUptime distingue sa propre adresse, les pages de statut et les domaines personnalisés par l'en-tête `Host` : le proxy doit donc transmettre celui qu'a envoyé le navigateur. Nginx : `proxy_set_header Host $host;`. Apache : `ProxyPreserveHost On`.
- **HTTPS.** Un proxy qui termine TLS doit envoyer `X-Forwarded-Proto: https`, sans quoi OneUptime écrit des liens `http://` et ne garde pas les cookies de connexion en HTTPS. Nginx : `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Les mises à jour en direct ouvrent un WebSocket sur `/realtime/`. Sans lui, les pages se rabattent sur le long-polling, plus lent, qui demande que les requêtes de chaque page atteignent le même serveur d'application. Nginx : `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` et `proxy_set_header Connection "upgrade";`. Cloudflare : **WebSockets**, sous **Network**.
- **Requêtes de 50 Mo.** OneUptime accepte des requêtes jusqu'à 50 Mo : pièces jointes, captures d'écran des sondes, lots de télémétrie. Nginx refuse plus de 1 Mo sauf indication contraire : `client_max_body_size 50M;`. ingress-nginx : l'annotation `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP via gRPC.** Rien à changer, sauf si des exportateurs envoient de l'OTLP via gRPC à cette adresse. Le proxy doit alors parler HTTP/2 et être configuré comme l'explique [Via votre propre proxy](/docs/installation/docker-compose#via-votre-propre-proxy).

OneUptime reconnaît le proxy à ses réponses : ses en-têtes `Server` et `Via`, et ses pages d'erreur. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare, et les équilibreurs de charge d'AWS et de Google Cloud ont chacun leur propre ligne ; tout autre proxy reçoit les lignes des proxys les plus courants. La vérification envoie environ 55 Mo à travers le proxy, dont OneUptime ne garde rien. Un `HOST` propre au serveur, comme `localhost`, n'est pas vérifié.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Changez dans votre proxy la ligne que nomme un constat, rechargez le proxy, puis exécutez à nouveau `npm run doctor`. [Configurer le proxy](/docs/installation/docker-compose#configurer-le-proxy) donne des configurations pour Caddy et Nginx qui laissent tout passer. Sans proxy à vous, c'est l'ingress de OneUptime qui répond, et il laisse tout passer.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` exécute la vérification depuis un pod de l'application, à travers ce qui se trouve devant la release : [Vérifier votre installation](/docs/installation/kubernetes#vérifier-votre-installation) indique comment l'obtenir. La passerelle du chart laisse tout passer, tout comme un contrôleur d'ingress de la classe `nginx` (`ingress.enabled`), avec les annotations que le chart définit sur son Ingress. Pour une autre classe, ajoutez ce dont son contrôleur a besoin à `ingress.annotations` dans vos valeurs Helm, puis exécutez `helm upgrade` et à nouveau `diagnose.sh`. Un équilibreur de charge ou un CDN devant le cluster se configure dans sa propre console.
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

### Certificats des domaines personnalisés

OneUptime ne peut pas renouveler les certificats des domaines personnalisés de certains projets, pour une cause propre à ce serveur : le port 80 est fermé à Internet, le serveur ne peut pas joindre Let's Encrypt, ou son compte Let's Encrypt a atteint une limite. Le constat s'ouvre quand les renouvellements échouent depuis un jour et qu'il reste moins de trois semaines à un certificat : il reste donc du temps avant que les navigateurs refusent le domaine. Un domaine qui échoue pour une cause qui lui est propre, comme son enregistrement DNS, n'est pas compté : ses propriétaires du projet reçoivent un e-mail à la place.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Ouvrez le port 80 à Internet, dans le pare-feu du serveur et chez votre fournisseur cloud, et faites-le arriver à OneUptime : un proxy placé devant doit laisser passer `/.well-known/acme-challenge/`. Laissez le serveur joindre `acme-v02.api.letsencrypt.org` en HTTPS.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Laissez Let's Encrypt joindre le port 80 de l'équilibreur de charge du cluster, et faites qu'un proxy placé devant OneUptime laisse passer `/.well-known/acme-challenge/`. Laissez les pods de OneUptime joindre `acme-v02.api.letsencrypt.org` en HTTPS.
:::

Il n'y a rien à redémarrer : OneUptime réessaie de lui-même, au plus tard six heures après la dernière tentative. **Réseau et domaines** compte les domaines personnalisés dont le renouvellement échoue encore, par raison.

### Vérification des certificats TLS

`NODE_TLS_REJECT_UNAUTHORIZED=0` désactive les vérifications de certificat pour chaque connexion HTTPS qu'établit OneUptime : n'importe qui sur le réseau peut donc lire et modifier ce qu'il envoie. Faites plutôt confiance à l'autorité de certification qu'utilise votre réseau, avec un seul paramètre : [Faire confiance à votre propre autorité de certification](/docs/self-hosted/private-network-access#faire-confiance-à-votre-propre-autorité-de-certification) donne chaque étape.

:::tabs
@tab Docker Compose
Retirez `NODE_TLS_REJECT_UNAUTHORIZED` du `docker-compose.override.yml` qui le définit : `config.env` ne le transmet à aucun conteneur, pas plus que `NODE_EXTRA_CA_CERTS`. Mettez le certificat de votre autorité de certification dans un fichier PEM sur le serveur, et nommez ce fichier avec `TRUSTED_CA_CERTIFICATES_FILE` dans `config.env`. Exécutez ensuite `npm start`.
@tab Kubernetes
Définissez `ssl.skipVerification` à `false`, et retirez `NODE_TLS_REJECT_UNAUTHORIZED` de tout `extraEnv`. Donnez le certificat de votre autorité de certification dans `ssl.trustedCaBundle`, qui le monte dans chaque pod qui exécute le code de OneUptime. Exécutez ensuite `helm upgrade`.
:::

### Votre propre autorité de certification

OneUptime fait confiance aux autorités de certification à vous qu'on lui donne, en plus des autorités publiques : pour un relais SMTP, un fournisseur SSO, un webhook, un site surveillé ou un proxy qui inspecte le TLS. Le constat indique que leur fichier n'a pas pu être lu ou ne contient aucun certificat, si bien que OneUptime refuse les serveurs qu'elles ont signés, ou que l'une d'elles expire bientôt ou a expiré.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

La deuxième commande liste les certificats du fichier que nomme `TRUSTED_CA_CERTIFICATES_FILE` : l'expiration de chacun, puis son sujet. Mettez dans ce fichier les certificats de vos autorités de certification au format PEM, y compris les certificats renouvelés, et rendez-le lisible par tous (`chmod 644`). Redémarrez ensuite OneUptime : `npm stop`, puis `npm start`. `npm run doctor` vérifie aussi le fichier.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

La dernière commande liste les certificats du bundle : l'expiration de chacun, puis son sujet ; avec `ssl.trustedCaBundle.pem`, mettez-les vous-même dans `ca.pem` ; avec une clé autre que `ca.crt`, nommez-la à la place de `ca\.crt`. Mettez dans le bundle les certificats de vos autorités de certification au format PEM, y compris les certificats renouvelés. Exécutez ensuite `helm upgrade`, et redémarrez les pods de OneUptime quand le bundle est une ConfigMap ou un Secret à vous : ils le lisent à leur démarrage.
:::

[Faire confiance à votre propre autorité de certification](/docs/self-hosted/private-network-access#faire-confiance-à-votre-propre-autorité-de-certification) donne chaque étape.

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
npm run logs -- app | grep -A 5 "Startup Migration Failed"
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

Un administrateur principal peut changer chaque paramètre de ce serveur et gérer chaque projet et chaque utilisateur : un mot de passe volé suffirait donc pour en prendre le contrôle. Le constat nomme chaque administrateur principal qui se connecte avec un simple mot de passe. Chacun d'eux active l'authentification à deux facteurs sur son propre profil dans le tableau de bord, comme le montre [Activer l'authentification à deux facteurs](/docs/introduction/your-account#activer-lauthentification-à-deux-facteurs). Ou activez **Exiger l'authentification à deux facteurs de chaque administrateur principal** dans **Admin Dashboard > Paramètres > Authentification** : chacun d'eux configure alors une application d'authentification ou une clé de sécurité à sa prochaine connexion. Tant qu'ils ne l'ont pas tous fait, le constat ne nomme personne : il indique combien il en reste, et vous n'avez rien à faire. Les administrateurs principaux dont les comptes ont été créés par l'authentification unique sont laissés de côté : leur fournisseur d'identité demande le second facteur.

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
npm run logs -- app | grep -i license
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
npm run logs -- app | grep -i -E 'whatsapp|telegram'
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
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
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

Quand l'e-mail de ce serveur cesse de fonctionner, OneUptime ne peut pas prévenir les administrateurs principaux par e-mail. Il les prévient par push, sur chaque appareil sur lequel ils se sont connectés à l'application OneUptime, ou par SMS, au numéro indiqué dans la carte **Notifications de panne** sous **Santé OneUptime** dans l'Admin Dashboard. Le constat indique que ni l'un ni l'autre n'atteindrait personne : aucun administrateur principal n'a d'appareil que le push atteint, et aucun numéro ne reçoit de SMS. Connectez-vous à l'application OneUptime en tant qu'administrateur principal, ou indiquez sur cette carte un numéro auquel envoyer des SMS, qui passent par les propres réglages SMS du serveur. Sélectionnez ensuite **Envoyer le test** sur cette carte : il indique ce qu'a donné chaque moyen. Voir [Être prévenu quand l'e-mail ou les sondes s'arrêtent](/docs/emails/email-providers#être-prévenu-quand-le-mail-ou-les-sondes-sarrêtent).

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

### Alertes d'astreinte en échec

Des alertes d'astreinte n'ont pas pu être livrées au cours de la dernière heure, tous projets confondus : le constat dit combien, et avec quels codes les fournisseurs ont répondu. **Livraison**, sous **Santé OneUptime** dans l'Admin Dashboard, liste chaque code avec ce qu'il signifie, le nombre de projets qu'il touche, et si ces alertes sont passées par les paramètres du serveur ou par ceux d'un projet. Corrigez les paramètres ou le compte fournisseur que nomme le code : ceux du serveur sur leur page sous **Paramètres** dans l'Admin Dashboard, et le compte Twilio, le serveur SMTP ou la connexion d'espace de travail propres à un projet dans ce projet. Chaque message, et ce qu'a répondu le fournisseur, se trouve dans les [journaux de notification](/docs/notifications/notification-logs) de son projet.

Le constat disparaît une heure après la fin des échecs :

:::tabs
@tab Docker Compose
`npm run doctor` le liste jusque-là :

```bash
npm run doctor
```
@tab Kubernetes
`helm test` le liste jusque-là :

```bash
helm test my-oneuptime --logs
```
:::

### Politiques d'astreinte qui ne démarrent pas

Des exécutions de politique d'astreinte n'ont pas pu démarrer au cours de la dernière heure : elles n'ont donc alerté personne. Le constat dit combien. Une exécution ne démarre pas quand, par exemple, la base de données ne répond pas à temps ou que sa politique a été supprimée un instant plus tôt. Le journal nomme la politique de chaque exécution, l'incident, l'alerte ou l'épisode pour lequel elle était lancée, et la raison, sur une ligne contenant `could not be started`. L'onglet d'astreinte de cet enregistrement montre les exécutions qui ont bien démarré : alertez vous-même toute autre personne dont il a besoin. Le constat disparaît une heure après la dernière exécution qui n'a pas démarré.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Lisez aussi `npm run logs -- worker` quand les conteneurs `worker` tournent.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Lisez aussi `kubectl logs deploy/my-oneuptime-worker` avec `worker.enabled`.
:::

### Rebonds et plaintes pour spam des e-mails

Le service de messagerie propre au serveur a signalé que trop d'e-mails envoyés par le serveur au cours des dernières 24 heures ont rebondi définitivement, ou ont été marqués comme spam : voir [Lire les rebonds et les plaintes pour spam](/docs/emails/email-providers#lire-les-rebonds-et-les-plaintes-pour-spam). Les services de messagerie examinent un compte dont le taux de rebond atteint 5 % ou dont le taux de plaintes dépasse 0,1 %, et Amazon SES peut en suspendre un à 10 % ou 0,5 % : chaque e-mail que le serveur envoie échoue alors. Les deux taux figurent sur la carte **Rebonds et plaintes pour spam**, dans **Paramètres > Notifications > E-mails** de l'Admin Dashboard.

- Rebonds : **Adresses refusées par le serveur de messagerie**, sur la même page, liste chaque adresse qui a rebondi, et le **Journal des e-mails** de chaque projet marque les e-mails qui ont rebondi. Retirez ces adresses des abonnés aux pages de statut et des méthodes de notification.
- Plaintes pour spam : n'envoyez les e-mails des pages de statut qu'aux abonnés qui les ont demandés, et gardez le désabonnement à un clic.

Les taux ne comptent que les événements que le serveur a acceptés. Une requête qu'il a refusée, et un événement qu'il n'a pas pu enregistrer, figurent dans le journal de l'application :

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

## Vu depuis l'hôte et le cluster

OneUptime se vérifie de l'intérieur : il ne peut donc pas voir l'un de ses propres conteneurs qui redémarre sans cesse, le disque du serveur qui se remplit, ou un pod qui ne démarre jamais. Le doctor planifié les vérifie de l'extérieur, et signale ce qu'il trouve à Santé OneUptime : sous **Vu depuis l'hôte** sur Docker Compose, et **Vu depuis le cluster** sur Kubernetes, chacun avec l'heure de son dernier rapport. Un point à corriger est signalé une fois aux administrateurs principaux, comme les propres constats de OneUptime. Un rapport contient les mots et la correction de chaque constat, et jamais une ligne de journal ni un réglage.

- Sur Docker Compose, `npm start` planifie `npm run doctor -- --report` toutes les 15 minutes, avec un timer systemd, ou une ligne cron là où il ne peut pas utiliser systemd. `DOCTOR_SCHEDULE` dans `config.env` indique la fréquence : `5m`, `10m`, `15m`, `30m` ou `1h`, ou `off`.
- Sur Kubernetes, le CronJob doctor du chart Helm exécute `diagnose.sh` dans le namespace de OneUptime toutes les 15 minutes. Son rôle y lit les pods, les événements, les Jobs, les Deployments, les demandes de volume et les autoscalers de OneUptime, et ni un secret, ni un journal, ni un shell. `doctor.schedule.everyMinutes` dans vos valeurs Helm indique la fréquence, et `doctor.schedule.enabled: false` le désactive.

### Vu depuis l'hôte ou le cluster

Chaque constat donne ce que le doctor a trouvé, et sa correction. Une vérification qui n'a pas pu s'exécuter figure en dessous, avec la raison et ce qu'il faut faire. Quand le doctor n'a rien pu vérifier, c'est cela le constat, avec la raison et ce qu'il lui faut. Exécutez le doctor pour voir chacun en entier :

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Corrigez ce qu'il indique. Le rapport suivant omet ce qui est corrigé, et le constat disparaît.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Corrigez ce qu'il indique. Le rapport suivant du CronJob omet ce qui est corrigé, et le constat disparaît.
:::

### Aucun rapport du doctor planifié

Santé OneUptime le signale quand aucun rapport n'est arrivé pendant deux fois l'intervalle planifié : ce que seul l'hôte ou le cluster voit n'est pas vérifié tant qu'un rapport n'arrive pas.

:::tabs
@tab Docker Compose
Voyez si la planification s'exécute, et pourquoi une exécution n'a pas envoyé de rapport :

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Sans systemd, `crontab -l` affiche sa ligne, ou `/etc/cron.d/oneuptime-doctor` en tant que root. `npm start` remet la planification en place. Pour l'arrêter, définissez `DOCTOR_SCHEDULE=off` dans `config.env` et exécutez `npm start`.
@tab Kubernetes
Voyez les dernières exécutions du CronJob, et lisez le journal de l'une d'elles :

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

Un Job en échec dit pourquoi dans son journal. Pendant l'installation ou la mise à niveau de OneUptime, une exécution qui ne le trouve pas encore prêt se termine sans erreur, et la suivante vérifie à nouveau. Kubernetes supprime un Job en échec un jour après sa fin.

Pour l'arrêter, réglez `doctor.schedule.enabled` sur `false` dans vos valeurs Helm et exécutez `helm upgrade`. Santé OneUptime cesse d'attendre ses rapports 7 jours après le dernier.
:::

## Vérifications qui n'ont pas pu s'exécuter

OneUptime signale quand il n'a pas pu lire ce qu'il vérifie, plutôt que de le déclarer sain : les horloges de ses magasins de données, s'il refuse de la télémétrie, ou si `ENCRYPTION_SECRET` est la clé avec laquelle la base de données a été chiffrée. La raison figure dans le journal de l'application, sur une ligne qui nomme `AdminHealth`. Le plus souvent, un magasin de données n'a pas répondu : corrigez d'abord ce constat. Choisissez ensuite **Revérifier**.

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

## Constats qui ont leur propre guide

Ces constats renvoient au guide qui les traite, pour Docker Compose et Kubernetes :

| Constat | Guide |
| --- | --- |
| Migrations de la base de données en échec ou encore en cours, et une mise à niveau qui s'est arrêtée | [Relancer les migrations](/docs/installation/upgrading#relancer-les-migrations) |
| Tâches en arrière-plan, workers des files d'attente, tâches planifiées et propres vérifications de OneUptime | [Quand aucun serveur ne traite les files d'attente](/docs/self-hosted/architecture#quand-aucun-serveur-ne-traite-les-files-dattente) |
| Tâches en arrière-plan qui échouent sans cesse | [Quand des tâches en arrière-plan échouent sans cesse](/docs/self-hosted/architecture#quand-des-tâches-en-arrière-plan-échouent-sans-cesse) |
| Tâches planifiées qui ne s'exécutent pas, échouent sans cesse ou sont sautées | [Quand une tâche planifiée s'arrête ou échoue sans cesse](/docs/self-hosted/architecture#quand-une-tâche-planifiée-sarrête-ou-échoue-sans-cesse) |
| Redémarrages de processus, mémoire, boucle d'événements et processus manquants | [Quand un processus redémarre sans cesse](/docs/self-hosted/architecture#quand-un-processus-redémarre-sans-cesse) |
| Versions mélangées, paramètres qui diffèrent entre les pods, et version d'une sonde globale | [Quand des parties de OneUptime exécutent des versions ou des réglages différents](/docs/self-hosted/architecture#quand-des-parties-de-oneuptime-exécutent-des-versions-ou-des-réglages-différents) |
| Runners globaux | [Quand un Runner global cesse d'envoyer des heartbeats](/docs/runbooks/agents#quand-un-runner-global-cesse-denvoyer-des-heartbeats) |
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
| Mots de passe des magasins de données | [Mots de passe des magasins de données](/docs/self-hosted/secrets#mots-de-passe-des-magasins-de-données) |
| E-mail entrant | [Configurer OneUptime](/docs/self-hosted/sendgrid-inbound-email#configurer-oneuptime) |
| Callbacks Twilio refusés | [Configurer l'accès réseau](/docs/self-hosted/twilio-integration#3-configurer-laccès-réseau) |
| Callbacks Twilio qui n'atteignent pas ce serveur | [Publier les callbacks depuis un déploiement privé](/docs/self-hosted/twilio-integration#publier-les-callbacks-depuis-un-déploiement-privé) |
| Chart Helm, sur Kubernetes | [Ce dont le chart avertit](/docs/installation/kubernetes#ce-dont-le-chart-avertit) |
| Écritures de télémétrie | [Paramètres dont la valeur par défaut a changé](/docs/installation/upgrading#paramètres-dont-la-valeur-par-défaut-a-changé) |
| Version, mise à niveau en cours, et base de données migrée par une version plus récente | [Mise à niveau](/docs/installation/upgrading), sur le démarrage rapide autonome [Mettre à jour le démarrage rapide](/docs/installation/docker-compose#mettre-à-jour-le-démarrage-rapide) |
| Versions des magasins de données : plus anciennes que celles sur lesquelles OneUptime fonctionne, en fin de vie, ou plus récentes que celles avec lesquelles OneUptime est testé | [Versions des magasins de données](/docs/installation/upgrading#versions-des-magasins-de-données) |
