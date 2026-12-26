# Déplacer OneUptime

Déplacez un OneUptime auto-hébergé, avec ses utilisateurs, ses moniteurs, ses incidents, les identifiants qu'il stocke et ses sondes, vers un nouveau serveur Docker Compose, de Docker Compose vers Kubernetes, vers un nouveau cluster Kubernetes, ou du PostgreSQL intégré vers un PostgreSQL que gère votre fournisseur cloud. Les commandes sont celles de OneUptime 18.4, de ses scripts et de son chart Helm.

:::cards
- [Avant le déplacement](#avant-le-déplacement): L'ordre que suit chaque déplacement, et pourquoi.
- [De Docker Compose à Docker Compose](#de-docker-compose-à-docker-compose): La même installation sur un nouveau serveur.
- [De Docker Compose à Kubernetes](#de-docker-compose-à-kubernetes): De `config.env` au chart Helm.
- [De Kubernetes à Kubernetes](#de-kubernetes-à-kubernetes): Une release sur un nouveau cluster.
- [Vers un PostgreSQL managé](#vers-un-postgresql-managé): Amazon RDS, Cloud SQL ou Azure Database for PostgreSQL à la place du PostgreSQL intégré.
- [Paramètres et valeurs du chart](#paramètres-et-valeurs-du-chart): La valeur du chart que devient chaque paramètre de `config.env`.
:::

## Avant le déplacement

Chaque déplacement suit les mêmes étapes, dans cet ordre :

1. **Les clés d'abord.** Donnez à la nouvelle installation l'`ENCRYPTION_SECRET` de l'ancienne et ses autres clés avant son premier démarrage. OneUptime chiffre avec `ENCRYPTION_SECRET` les identifiants qu'il stocke, et ne démarre pas sur une base de données chiffrée avec une autre clé. PostgreSQL ne prend son mot de passe qu'au moment où il crée sa base de données, et une sonde ne garde ses moniteurs qu'avec sa propre clé.
2. **La même version des deux côtés.** Mettez d'abord à jour l'ancienne installation, puis installez cette version sur la nouvelle. Une sauvegarde se restaure aussi sur une version plus récente, mais un déplacement et une mise à niveau en même temps laissent deux causes possibles à un même problème.
3. **Sauvegarder avec OneUptime arrêté.** Arrêtez OneUptime, laissez tourner ses bases de données, et sauvegardez-les : rien n'est écrit après la sauvegarde.
4. **Restaurer dans une base de données vide.** OneUptime n'a jamais démarré sur la base de données de la nouvelle installation.
5. **Déplacer ClickHouse, ou repartir sans votre télémétrie.** ClickHouse contient vos journaux, traces et métriques. Ses propres commandes `BACKUP` et `RESTORE` les déplacent. Sautez-les, et la nouvelle installation démarre sans aucune donnée de télémétrie.
6. **Démarrer, et vérifier.** OneUptime ne démarre que si `ENCRYPTION_SECRET` est la clé avec laquelle ses données ont été chiffrées. Connectez-vous, retrouvez vos moniteurs, et ouvrez **Santé OneUptime** dans l'Admin Dashboard : rien n'y est listé à corriger.
7. **Basculer le DNS, et faire pointer vos sondes vers la nouvelle installation.** Gardez l'ancienne arrêtée : deux installations des mêmes données alerteraient toutes deux votre équipe.

Là où un Valkey fonctionne, comme sur Kubernetes, il contient des caches, des compteurs, des verrous et les approbations de flux de travail auxquelles personne n'a encore répondu, et rien de ce qu'il contient n'est déplacé : faites d'abord répondre à ces approbations. Sans lui, comme sur Docker Compose, les approbations sont dans PostgreSQL et sont déplacées avec lui. Gardez l'ancienne installation, ses volumes et ses sauvegardes jusqu'à ce que la nouvelle ait fonctionné comme prévu pendant quelques jours.

Sur l'édition Enterprise, les sauvegardes que fait l'Admin Dashboard se restaurent sur la nouvelle installation, sur Docker Compose ou sur Kubernetes : elles déplacent donc aussi une installation de Docker Compose vers le chart Helm. Voir [Passer sur un nouveau serveur](/docs/installation/backups#passer-sur-un-nouveau-serveur). Sa première étape est la première étape de cette page : les clés.

## De Docker Compose à Docker Compose

Exécutez chaque commande dans le dossier `oneuptime` du serveur qu'elle nomme.

:::steps
### Copier config.env sur le nouveau serveur

Sur le nouveau serveur, clonez la branche release, comme le fait [Installer OneUptime](/docs/installation/docker-compose#installer-oneuptime), et copiez le `config.env` de l'ancien serveur dans le nouveau dossier. Mettez l'adresse et le dossier de votre ancien serveur à la place de `you@old-server:oneuptime` :

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

N'exécutez pas encore `npm start` : le premier démarrage crée les bases de données, avec les mots de passe de `config.env`. Gardez `HOST` tel quel : les liens des e-mails, les pages de statut, les sondes et les agents l'utilisent tous. Une clé que OneUptime lit depuis un fichier (voir [Lire les secrets depuis des fichiers](/docs/self-hosted/hardening#lire-les-secrets-depuis-des-fichiers)) n'est pas dans `config.env` : copiez aussi ce fichier et votre `docker-compose.override.yml`, aux mêmes chemins.

### Mettre à jour l'ancien serveur

Mettez à jour l'ancien serveur vers la dernière version, comme l'indique [Mettre à jour OneUptime](/docs/installation/docker-compose#mettre-à-jour-oneuptime), pour que les deux fassent tourner la même version :

```bash
git checkout release
npm run update
```

Vérifiez ensuite que la version que fait tourner l'ancien serveur est celle que contient le nouveau dossier :

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Exécutez la première ligne n'importe où, avec votre adresse, et la seconde dans le dossier `oneuptime` du nouveau serveur.

### Arrêter l'ancien serveur et le sauvegarder

Sur l'ancien serveur, arrêtez OneUptime, démarrez PostgreSQL et ClickHouse seuls, et sauvegardez-les :

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` écrit la sauvegarde de PostgreSQL dans `Backups/db-<date>T<time>Z-v<version>.backup`, et fait écrire à ClickHouse la sienne, `move`, dans son volume. La dernière ligne la copie dans le dossier `move-clickhouse`. La sauvegarde de ClickHouse demande deux fois la place de ses données : dans son volume, et dans `move-clickhouse`. Pour laisser votre télémétrie derrière vous, exécutez `npm run backup` seul, et sautez [Restaurer ClickHouse sur le nouveau serveur](#restaurer-clickhouse-sur-le-nouveau-serveur).

Arrêtez ensuite aussi les bases de données de l'ancien serveur :

```bash
npm stop
```

### Copier les sauvegardes sur le nouveau serveur

Depuis l'ancien serveur :

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### Démarrer les bases de données du nouveau serveur

Sur le nouveau serveur, démarrez PostgreSQL et ClickHouse seuls. PostgreSQL crée sa base de données avec le mot de passe de `config.env`, et la base de données est vide :

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### Restaurer ClickHouse sur le nouveau serveur

Copiez la sauvegarde de ClickHouse dans son volume, rendez ClickHouse propriétaire de la copie, et restaurez-la :

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

La dernière ligne affiche l'identifiant de la restauration et `RESTORED`. `oneuptime` est le `CLICKHOUSE_DATABASE` de `config.env` : mettez le vôtre à sa place si vous l'avez changé. ClickHouse passe avant PostgreSQL parce que OneUptime démarre dès que PostgreSQL est restauré, avec le `npm start` ci-dessous.

### Restaurer PostgreSQL sur le nouveau serveur

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` vérifie que `ENCRYPTION_SECRET` est la clé avec laquelle la sauvegarde a été chiffrée, et s'arrête si ce n'est pas le cas. Il restaure la sauvegarde dans une nouvelle base de données, la met au niveau de cette version, et la met à la place de la base vide. `--no-safety-backup` omet la sauvegarde de sécurité de la base de données vide. OneUptime ne tournait pas : la restauration laisse donc son démarrage à `npm start`, qui se termine par **OneUptime is up!** Voir [Sauvegarder et restaurer](/docs/installation/docker-compose#sauvegarder-et-restaurer) pour ce que fait la restauration à chaque étape.

### Vérifier le nouveau serveur

OneUptime a démarré : `ENCRYPTION_SECRET` est donc la clé avec laquelle vos données ont été chiffrées, car OneUptime ne démarre pas sur une base de données chiffrée avec une autre. Connectez-vous avec un compte de l'ancien serveur, et retrouvez vos projets, moniteurs et incidents. Dans l'Admin Dashboard, **Santé OneUptime** ne liste rien à corriger. Supprimez ensuite les copies de la sauvegarde de ClickHouse, sur les deux serveurs :

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

Sur l'ancien serveur, `move` se trouve dans le volume `clickhouse`, qui reste tel quel jusqu'à ce que vous supprimiez le volume.

### Faire pointer le DNS vers le nouveau serveur

Faites pointer l'enregistrement DNS de `HOST` vers le nouveau serveur. Sa sonde et son agent Runbook tournent avec les anciennes clés : ce sont donc ceux de l'ancien serveur, moniteurs compris. Les sondes, agents et collecteurs que vous faites tourner ailleurs se connectent à `HOST`, et suivent l'enregistrement DNS. Gardez l'ancien serveur arrêté, avec ses volumes, jusqu'à ce que le nouveau ait fonctionné comme prévu pendant quelques jours.
:::

## De Docker Compose à Kubernetes

`npm run export-helm-values` transforme `config.env` en valeurs du chart Helm, et les données passent par des sauvegardes. Définissez d'abord ces variables, sur l'ordinateur où vous exécutez `helm` et `kubectl` :

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Exporter config.env en valeurs Helm

Sur le serveur Docker Compose, dans le dossier `oneuptime` :

```bash
npm run export-helm-values
```

Il écrit `oneuptime-values.yaml` : les valeurs du chart pour chaque paramètre que `config.env` a changé par rapport à `config.example.env`, et toujours pour l'adresse, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, les clés de la sonde et de l'agent Runbook, et les mots de passe des bases de données. Un paramètre que lit OneUptime et pour lequel le chart n'a pas de valeur propre va dans `extraEnv`. Il affiche la valeur qu'est devenu chaque paramètre, et nomme chaque paramètre qu'il n'a pas repris, avec la raison : lisez cette liste. Le fichier contient vos clés : gardez-le donc aussi précieusement que `config.env`. Copiez-le sur l'ordinateur où vous exécutez `helm`.

Un paramètre encore à une valeur par défaut qu'un `config.example.env` plus ancien livrait, comme `VAPID_SUBJECT=mailto:support@oneuptime.com`, n'est pas un choix de votre part. Si `npm run update` change de lui-même cette valeur par défaut, l'export laisse le paramètre à la valeur par défaut du chart. Si `npm run update` vous laisse décider, l'export le reprend. Dans les deux cas, l'export nomme le paramètre et dit pourquoi. Un paramètre que nomme `ONEUPTIME_KEEP_OLD_DEFAULTS` est repris comme le vôtre.

Un PostgreSQL, ClickHouse ou Valkey à vous, nommé par `DATABASE_HOST`, `CLICKHOUSE_HOST` ou `VALKEY_HOST`, va dans `externalPostgres`, `externalClickhouse` ou `externalValkey`, et celui du chart est désactivé. Vos données y sont déjà : sautez sa sauvegarde et sa restauration ci-dessous.

### Installer le chart à la même version

Trouvez la version que fait tourner le serveur Docker Compose, puis installez le chart de cette version, avec les pods de OneUptime lui-même désactivés pour l'instant : `deployment.disableDeployments` démarre PostgreSQL, ClickHouse et Valkey seuls.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Ajoutez `-f values.yaml` avec ce dont le cluster a besoin et dont Docker Compose n'avait pas besoin, comme son ingress : voir [Installer le chart](/docs/installation/kubernetes#installer-le-chart). Attendez que `kubectl get pods -n $NAMESPACE` montre les pods PostgreSQL, ClickHouse et Valkey `Running`.

### Arrêter Docker Compose et le sauvegarder

Sur le serveur Docker Compose, arrêtez OneUptime, démarrez PostgreSQL et ClickHouse seuls, et sauvegardez-les :

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Copiez `Backups/db-<date>T<time>Z-v<version>.backup` et le dossier `move-clickhouse` sur l'ordinateur où vous exécutez `kubectl`. Pour laisser votre télémétrie derrière vous, exécutez `npm run backup` seul, et sautez [Restaurer ClickHouse sur Kubernetes](#restaurer-clickhouse-sur-kubernetes).

### Restaurer PostgreSQL sur Kubernetes

Copiez la sauvegarde dans le pod PostgreSQL, et vérifiez que la base de données est vide :

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

Il affiche `0` : OneUptime n'a pas démarré dessus. Restaurez-y la sauvegarde, avec les options qu'utilise `npm run restore`, puis supprimez la copie :

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` est la base de données du chart, `postgresql.auth.database`, vers laquelle un `DATABASE_NAME` à vous a été exporté. Ces étapes valent pour le PostgreSQL propre au chart. Pour CloudNativePG, passez d'abord sur celui-ci, puis suivez [Migrer vers CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### Restaurer ClickHouse sur Kubernetes

Copiez la sauvegarde de ClickHouse dans son pod, rendez ClickHouse propriétaire de la copie, restaurez-la, puis supprimez la copie :

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

La restauration affiche son identifiant et `RESTORED`. Ces étapes valent pour le ClickHouse propre au chart, qui garde ses données sur le volume du pod : il lui faut de la place pour la sauvegarde à côté des données.

### Démarrer OneUptime sur Kubernetes

Mettez à niveau la release sans `deployment.disableDeployments`, avec la même version et les mêmes fichiers de valeurs :

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

Le Job de migration s'exécute d'abord, sans rien à faire sur des données de cette version, puis les pods de OneUptime démarrent. Une fois que `kubectl get pods -n $NAMESPACE` montre chaque pod `Running` et prêt, `helm test $RELEASE -n $NAMESPACE --logs` demande à OneUptime ce qui ne va pas chez lui. Connectez-vous avec un compte du serveur Docker Compose, retrouvez vos moniteurs, et ouvrez **Santé OneUptime** dans l'Admin Dashboard.

### Faire pointer le DNS vers le cluster

Faites pointer l'enregistrement DNS de `HOST` vers l'ingress du cluster. La sonde du chart, `probes.one`, a pour clé `GLOBAL_PROBE_1_KEY` : c'est la `probe-1` du serveur Docker Compose, moniteurs compris. Gardez le serveur Docker Compose arrêté, avec ses volumes, jusqu'à ce que le cluster ait fonctionné comme prévu pendant quelques jours.
:::

## De Kubernetes à Kubernetes

Exécutez chaque commande avec `kubectl` et `helm` sur le cluster que nomme son étape : `kubectl config use-context` bascule les deux. Définissez d'abord ces variables :

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Copier les valeurs et les clés

Sur l'ancien cluster, enregistrez les valeurs de la release, et affichez les clés et mots de passe que le chart a créés :

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Définissez chaque clé qu'il affiche dans `values.yaml`, sous son nom dans le chart :

| Affiché comme | À définir comme |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

Les clés que vous gardez dans vos propres Secrets, nommés par les valeurs `existingSecret` ou `externalSecrets`, y restent : créez aussi ces Secrets sur le nouveau cluster. `values.yaml` contient maintenant vos clés : gardez-le aussi précieusement qu'elles.

### Installer la même version sur le nouveau cluster

Sur l'ancien cluster, `helm list -n $NAMESPACE` montre le chart que fait tourner la release, comme `oneuptime-18.4.0`. Installez cette version sur le nouveau cluster, avec les pods de OneUptime lui-même désactivés pour l'instant :

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Arrêter l'ancien cluster et le sauvegarder

Sur l'ancien cluster, arrêtez les pods de OneUptime, en laissant tourner ses bases de données :

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Faites un dump de PostgreSQL dans son pod, copiez le dump à l'extérieur, et vérifiez que la copie est identique :

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

Faites ensuite sauvegarder ClickHouse par lui-même, et copiez cette sauvegarde à l'extérieur :

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

Le `BACKUP` affiche son identifiant et `BACKUP_CREATED`. Pour laisser votre télémétrie derrière vous, sautez-le.

### Restaurer sur le nouveau cluster

Sur le nouveau cluster, restaurez PostgreSQL et ClickHouse avec les commandes de [Restaurer PostgreSQL sur Kubernetes](#restaurer-postgresql-sur-kubernetes) et de [Restaurer ClickHouse sur Kubernetes](#restaurer-clickhouse-sur-kubernetes), avec `DUMP=oneuptime-move.dump`.

### Démarrer OneUptime sur le nouveau cluster

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Vérifiez-le comme dans [Démarrer OneUptime sur Kubernetes](#démarrer-oneuptime-sur-kubernetes).

### Faire pointer le DNS vers le nouveau cluster

Faites pointer l'enregistrement DNS de `HOST` vers l'ingress du nouveau cluster. Les sondes ont leurs anciennes clés : ce sont donc celles de l'ancien cluster, moniteurs compris. Gardez l'ancienne release arrêtée, avec ses volumes, jusqu'à ce que le nouveau cluster ait fonctionné comme prévu pendant quelques jours.
:::

## Vers un PostgreSQL managé

Déplacez le PostgreSQL de OneUptime vers un PostgreSQL que gère votre fournisseur cloud, comme Amazon RDS, Google Cloud SQL ou Azure Database for PostgreSQL. OneUptime, ClickHouse et les clés restent où ils sont.

:::steps
### Créer la base de données

Créez un utilisateur pour OneUptime sur le PostgreSQL managé, et une base de données dont il est propriétaire. L'utilisateur doit aussi pouvoir créer des bases de données : `npm run restore` restaure dans une nouvelle base de données, puis la renomme.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

Sur Docker Compose, prenez la version majeure que fait tourner votre installation, `POSTGRES_VERSION` dans `config.env` (17 sur une nouvelle installation, 15 quand elle n'est pas définie) : `npm run backup` fait son dump avec le `pg_dump` de cette version, qui ne peut pas exporter un serveur plus récent.

### Arrêter OneUptime et sauvegarder PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Arrêtez les pods de OneUptime et faites un dump de PostgreSQL dans son pod, comme le fait [Arrêter l'ancien cluster et le sauvegarder](#arrêter-lancien-cluster-et-le-sauvegarder), sans copier le dump à l'extérieur. `VERSION` est la version du chart que fait tourner la release, que montre `helm list -n $NAMESPACE`.
:::

### Faire pointer OneUptime vers le PostgreSQL managé

:::tabs
@tab Docker Compose
Définissez ceci dans `config.env`, avec l'adresse de votre base de données. Avec les paramètres `DATABASE_BACKUP_*`, la sauvegarde nocturne continue de porter sur elle, et les paramètres `DATABASE_RESTORE_*` désignent la base où l'étape suivante restaure :

```ini title="config.env"
DATABASE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_PORT=5432
DATABASE_USERNAME=oneuptime
DATABASE_PASSWORD=<password>
DATABASE_NAME=oneuptimedb
DATABASE_BACKUP_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_BACKUP_PORT=5432
DATABASE_BACKUP_USERNAME=oneuptime
DATABASE_BACKUP_NAME=oneuptimedb
DATABASE_RESTORE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_RESTORE_PORT=5432
DATABASE_RESTORE_USERNAME=oneuptime
DATABASE_RESTORE_NAME=oneuptimedb
```

Quand votre fournisseur demande TLS, définissez `DATABASE_SSL_ENABLED=true` et `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, pour que OneUptime vérifie le certificat de la base de données. Mettez la CA qui l'a signé dans `DATABASE_SSL_CA`, sauf si une CA publique l'a signé, comme chez Azure Database for PostgreSQL : Amazon RDS et Google Cloud SQL ont la leur ([la CA qu'il faut à chaque fournisseur](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Ne définissez `DATABASE_SSL_CERT` et `DATABASE_SSL_KEY` que s'il demande un certificat client.
@tab Kubernetes
Désactivez le PostgreSQL du chart, et nommez le vôtre, dans le `values.yaml` avec lequel tourne la release :

```yaml title="values.yaml"
postgresql:
  enabled: false
externalPostgres:
  host: oneuptime.abc123.eu-west-1.rds.amazonaws.com
  port: 5432
  username: oneuptime
  password: <password>
  database: oneuptimedb
```

Quand votre fournisseur demande TLS, définissez `externalPostgres.ssl.enabled: true` et `externalPostgres.ssl.verify: true`, pour que OneUptime vérifie le certificat de la base de données, avec la CA qui l'a signé dans `externalPostgres.ssl.ca`, sauf si une CA publique l'a signé ([la CA qu'il faut à chaque fournisseur](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Ne définissez `externalPostgres.ssl.cert` et `externalPostgres.ssl.key` que s'il demande un certificat client.
:::

### Restaurer dans le PostgreSQL managé

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
La restauration restaure la sauvegarde la plus récente, celle que vous venez de faire, dans une nouvelle base de données du PostgreSQL managé, et la met à la place de la base vide. `npm start` démarre ensuite OneUptime dessus.
@tab Kubernetes
Restaurez le dump depuis le pod PostgreSQL dans le PostgreSQL managé, que le pod doit pouvoir joindre :

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Démarrez ensuite OneUptime avec les nouvelles valeurs :

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### Vérifier OneUptime sur le PostgreSQL managé

Connectez-vous, retrouvez vos moniteurs, et ouvrez **Santé OneUptime** dans l'Admin Dashboard. Les données du PostgreSQL intégré restent où elles étaient : sur Docker Compose dans le volume `postgres`, sur lequel le conteneur `postgres` continue de tourner, et sur Kubernetes dans le `PersistentVolumeClaim` de `$RELEASE-postgresql`. Supprimez-les une fois que OneUptime a fonctionné comme prévu sur le PostgreSQL managé pendant quelques jours.
:::

## Paramètres et valeurs du chart

`npm run export-helm-values` donne au chart une valeur pour chaque paramètre de `config.env` qui en a une, et nomme les autres. Ceux dont un déplacement a le plus besoin :

| `config.env` | La valeur du chart |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, or `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, or `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, or `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| `APP_TAG` de l'édition Enterprise, ou `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| Un paramètre que lit OneUptime et pour lequel le chart n'a pas de valeur, comme `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

Quand `DATABASE_HOST`, `CLICKHOUSE_HOST` ou `VALKEY_HOST` nomme un serveur à vous, celui du chart est désactivé : `postgresql.enabled`, `clickhouse.enabled` ou `valkey.enabled` vaut `false`. La version du chart choisit les images : la version de `APP_TAG` est donc la `--version` que vous installez.

## Dépannage

:::details RESTORE indique qu'une table contient déjà des données
OneUptime a démarré sur le nouveau ClickHouse avant la restauration, et y a écrit. Arrêtez de nouveau OneUptime, en laissant tourner les bases de données, puis supprimez la base de données ClickHouse de la nouvelle installation, qui ne contient encore rien à vous, et restaurez de nouveau. Sur Docker Compose :

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Sur Kubernetes, envoyez la même ligne à `clickhouse-client` dans le pod ClickHouse, comme le fait la restauration.
:::

:::details RESTORE indique Permission denied
La copie de la sauvegarde appartient à l'utilisateur qui l'a copiée, et ClickHouse ne peut pas la lire. Exécutez de nouveau la ligne `chown` de la restauration, puis la restauration.
:::

:::details La sauvegarde indique que la sauvegarde File existe déjà
Une tentative précédente a laissé sa sauvegarde dans le volume de ClickHouse. Supprimez-la, puis sauvegardez de nouveau. Sur Docker Compose :

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

Sur Kubernetes, exécutez `rm -rf /var/lib/clickhouse/backups/move` dans le pod ClickHouse.
:::

:::details pg_restore s'arrête parce que quelque chose existe déjà
OneUptime a démarré sur la base de données du chart avant la restauration, et y a créé ses tables. Sur la nouvelle installation, où la base de données ne contient encore rien à vous, supprimez-la, recréez-la, et restaurez de nouveau :

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime ne démarre pas : ENCRYPTION_SECRET n'est pas la clé
La nouvelle installation a un autre `ENCRYPTION_SECRET` que celui avec lequel vos données ont été chiffrées. Définissez l'ancien, comme l'indique [Quand ENCRYPTION_SECRET ne correspond pas à la base de données](/docs/self-hosted/secrets#quand-encryption_secret-ne-correspond-pas-à-la-base-de-données), et redémarrez OneUptime.
:::

## Étapes suivantes

:::cards
- [Sauvegardes](/docs/installation/backups): Les sauvegardes planifiées de l'édition Enterprise, qui déplacent aussi une installation.
- [Kubernetes et Helm](/docs/installation/kubernetes): Faites tourner OneUptime sur votre propre cluster.
- [Secrets](/docs/self-hosted/secrets): Chaque clé d'une installation, et ce que la changer casse.
:::
