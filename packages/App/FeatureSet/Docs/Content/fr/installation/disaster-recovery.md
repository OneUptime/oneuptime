# Reprise après sinistre

Ce que vous perdez avec un disque, un volume ou un serveur entier, combien de données chaque méthode de sauvegarde peut perdre, combien de temps prend une restauration, et comment vérifier que vos sauvegardes se restaurent avant d'en avoir besoin. Les commandes sont celles de OneUptime 18.4, de ses scripts et de son chart Helm.

:::cards
- [Ce que contient chaque volume](#ce-que-contient-chaque-volume): Ce que coûte sa perte, comment récupérer, et si OneUptime vous le dit.
- [Ce qu'une sauvegarde peut perdre](#ce-quune-sauvegarde-peut-perdre): Le point de reprise et une durée de reprise indicative pour chaque méthode de sauvegarde.
- [Répéter une restauration](#répéter-une-restauration): Restaurer une sauvegarde là où elle ne remplace rien, la vérifier, et la chronométrer.
- [Garder ceci hors du serveur](#garder-ceci-hors-du-serveur): Les sauvegardes, les clés et la licence.
- [Quand activer VALKEY_APPEND_ONLY](#quand-activer-valkey_append_only): Rarement, et seulement là où un Valkey fonctionne. Son redémarrage ne perd aucun travail en file.
:::

## Ce que contient chaque volume

OneUptime garde ses données dans deux magasins de données. PostgreSQL contient tout ce que vous avez configuré : perdez-le sans sauvegarde, et vous repartez de zéro. ClickHouse contient la télémétrie, dont OneUptime peut se passer pour fonctionner. Là où un Valkey fonctionne aussi, comme sur Kubernetes, il contient des caches, des compteurs et des verrous, que OneUptime recrée.

### Volumes sur Docker Compose

Docker Compose garde chaque magasin de données dans un volume Docker nommé d'après le projet : `oneuptime_` suivi du nom du volume, sauf si vous avez changé `COMPOSE_PROJECT_NAME`. `docker volume ls` les liste.

| Volume | Ce qu'il contient | Ce que coûte sa perte | Comment récupérer | OneUptime vous le dit-il ? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Tout ce que vous avez configuré : projets, moniteurs, incidents, politiques d'astreinte, pages de statut, utilisateurs, fichiers téléversés, et les propres paramètres du serveur. | Tout. OneUptime redémarre comme un nouveau serveur, sans aucun compte. | Restaurez la dernière sauvegarde avec `npm run restore` (voir [Sauvegarder et restaurer](/docs/installation/docker-compose#sauvegarder-et-restaurer)), ou celle de l'édition Enterprise (voir [Restaurer une sauvegarde](/docs/installation/backups#restaurer-une-sauvegarde)). | Non : il affiche sa page d'inscription, comme un nouveau serveur. Tant que PostgreSQL ne répond pas, **Santé OneUptime** liste **PostgreSQL** (`postgres`). |
| `oneuptime_postgres-17` | Les données de PostgreSQL 17, une fois que `npm run upgrade-postgres` y a déplacé tout ce que contenait `oneuptime_postgres` : `config.env` indique alors `POSTGRES_VOLUME=postgres-17`. | Tout, comme la perte de `oneuptime_postgres` avant le passage. Jusqu'à ce que vous supprimiez `oneuptime_postgres`, celui-ci garde les données d'avant le passage, sans ce qui a été écrit depuis. | Restaurez la dernière sauvegarde avec `npm run restore`, comme pour `oneuptime_postgres`. | Non, comme pour `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Les journaux, métriques, traces, exceptions et journaux des moniteurs, et les enregistrements des tables que tient ClickHouse Keeper, dont ClickHouse a besoin pour y écrire. | L'historique de la télémétrie. OneUptime crée des tables vides au démarrage, et garde la nouvelle télémétrie à partir de là. | Restaurez une sauvegarde ClickHouse (voir [Restaurer ClickHouse sur le nouveau serveur](/docs/installation/move#restaurer-clickhouse-sur-le-nouveau-serveur)), ou repartez avec des tables vides. | Non. Tant que ClickHouse ne répond pas : **ClickHouse** (`clickhouse`). Quand son disque se remplit : **Disque ClickHouse** (`clickhouse-disk`). |
| `oneuptime_valkey` | Rien, sauf si un Valkey fonctionne, avec `ha` dans `COMPOSE_PROFILES`, et `VALKEY_APPEND_ONLY=yes` : alors le cache de OneUptime. | Tout au plus des compteurs, comme ceux des limites de débit : les tâches en attente d'exécution, et tout le reste qui ne doit pas être perdu, sont dans PostgreSQL. | Rien à restaurer. OneUptime remplit de nouveau son cache. | Non. Tant que Valkey ne répond pas : **Valkey** (`valkey`). Quand il ne peut pas écrire sur le volume : **Persistance Valkey** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | Les signatures de logiciels malveillants de ClamAV, quand `COMPOSE_PROFILES=clamav` l'exécute. | Un nouveau téléchargement des signatures. Les téléversements sont refusés jusqu'à ce que ClamAV réponde. | Rien à restaurer : ClamAV les télécharge à son démarrage. | Non. |
| `oneuptime_sip-voice-gateway-voices` | Les voix Piper qu'on y a placées pour le SIP Voice Gateway, quand `COMPOSE_PROFILES=sip-voice-gateway` l'exécute. | Ces voix. La passerelle prononce ses appels avec eSpeak-NG, que contient son image, jusqu'à ce qu'on les y replace. | Replacez-y les fichiers `.onnx` de Piper et leurs fichiers `.onnx.json` (voir [SMS et appels en réseau isolé](/docs/self-hosted/air-gapped-sms-and-calls)). | Non. |
| `oneuptime_telemetry-wal` | Les journaux, métriques et traces que l'application a acceptés et pas encore écrits dans ClickHouse, avec un dossier propre à chaque conteneur de l'application. Il est vide, sauf quand ClickHouse est absent ou occupé. | Cette télémétrie, alors que sa réception a été confirmée à ses émetteurs. Tant que ClickHouse répond, rien : l'application écrit ce qu'elle accepte dans ClickHouse en quelques secondes. | Rien à restaurer : Docker recrée le volume au prochain `npm start`. Un conteneur qui démarre écrit dans ClickHouse ce que les conteneurs arrêtés y ont laissé. | Non. Tant que ClickHouse ne répond pas : **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | La clé à laquelle `probe-1` et `browser-runner` se reconnaissent, recréée à chaque démarrage. | Rien. | Rien à restaurer. | Non. |

Sans Valkey, l'`app` garde dans sa propre mémoire ce que Valkey garderait. Elle l'écrit dans PostgreSQL quand elle s'arrête : redémarrer ou mettre à jour OneUptime ne perd donc rien. Si elle est tuée ou si son serveur tombe en panne, tous ceux qu'elle allait alerter sont quand même alertés : seules les dernières secondes de quelques comptages sont perdues, et une personne qui se connectait à cet instant recommence. Si vous donnez plus tard un Valkey à OneUptime, ou si vous le désactivez à nouveau, ce qui a été compté suit, et ce qui ne doit pas se perdre reste dans PostgreSQL.

Deux éléments du dossier `oneuptime` comptent tout autant :

- **`config.env`** contient `ENCRYPTION_SECRET` et les autres clés, sauf si OneUptime en lit une depuis un fichier, comme celui que nomme `ENCRYPTION_SECRET_FILE` : ce fichier compte tout autant. OneUptime ne démarre pas sur une base de données chiffrée avec un autre `ENCRYPTION_SECRET`, et son journal et `npm run doctor` disent pourquoi. Sur une base de données d'avant la vérification de sa clé par OneUptime, il démarre, les identifiants qu'il stocke se lisent comme vides, les connexions par mot de passe échouent, et **Santé OneUptime** liste **Secret de chiffrement** (`encryption-secret-mismatch`). Voir [Secrets](/docs/self-hosted/secrets).
- **`Backups`** contient les sauvegardes que fait `npm run backup`. Un disque qui lâche les emporte avec lui, sauf si elles ont été copiées hors du serveur.

### Volumes sur Kubernetes

Le chart garde chaque magasin de données sur un PersistentVolumeClaim, où `<release>` est le nom de votre release. `kubectl get pvc -n <namespace>` les liste.

| Volume | Ce qu'il contient | Ce que coûte sa perte | Comment récupérer | OneUptime vous le dit-il ? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | Le PostgreSQL intégré : tout ce que vous avez configuré, comme sur Docker Compose. | Tout. OneUptime redémarre comme un nouveau serveur, sans aucun compte. | Restaurez la dernière sauvegarde : l'instantané du volume pris par votre cloud, un dump (voir [Restaurer le PostgreSQL intégré à partir d'un dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)), ou la sauvegarde de l'édition Enterprise (voir [Restaurer une sauvegarde](/docs/installation/backups#restaurer-une-sauvegarde)). | Non, comme sur Docker Compose. Tant que PostgreSQL ne répond pas : **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | Le ClickHouse intégré : la télémétrie, et les enregistrements des tables que tient son Keeper. | L'historique de la télémétrie. | Restaurez une sauvegarde ClickHouse : celle de l'édition Enterprise, ou celle de ClickHouse lui-même (voir [Restaurer ClickHouse sur Kubernetes](/docs/installation/move#restaurer-clickhouse-sur-kubernetes)). Ou repartez avec des tables vides, que le Job migrate crée au prochain `helm upgrade`. | Non. Tant que ClickHouse ne répond pas : **ClickHouse** (`clickhouse`). Quand son disque se remplit : **Disque ClickHouse** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Seulement avec `valkey.master.persistence.enabled` : le cache de OneUptime. | Tout au plus des compteurs, comme ceux des limites de débit : les tâches en attente d'exécution, et tout le reste qui ne doit pas être perdu, sont dans PostgreSQL. | Rien à restaurer. | Non. Tant qu'il ne répond pas : **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | Avec CloudNativePG : une copie de PostgreSQL pour chaque instance. | Un seul : rien, car les autres contiennent les mêmes données. Perdre celui du primaire peut perdre les dernières écritures que les standbys n'avaient pas encore reçues. Tous : tout. | Un seul : CloudNativePG reconstruit l'instance à partir des autres. Tous : restaurez un instantané de volume (voir [Restaurer le cluster CloudNativePG à partir d'un instantané de volume](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | Non. Tant que PostgreSQL ne répond pas : **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, un pour chaque réplica ClickHouse | Avec l'opérateur Altinity : une copie de la télémétrie pour chaque réplica. | Un seul : rien, tant que l'autre réplica contient les mêmes données. Tous : l'historique de la télémétrie. | Un seul : une fois que le réplica tourne sur un nouveau volume, vérifiez qu'il a rattrapé son retard dans **Santé OneUptime > ClickHouse**. Tous : comme pour le ClickHouse intégré. | **Santé OneUptime > ClickHouse** liste un réplica en retard ou manquant (édition Enterprise). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Avec l'opérateur Altinity : ClickHouse Keeper, qui tient les enregistrements des tables répliquées. | Un seul : rien, car les deux autres sont encore d'accord. Plus d'un : les tables de ClickHouse peuvent passer en lecture seule, et la nouvelle télémétrie n'est pas enregistrée. | Un seul : le nouveau rattrape son retard à partir des deux autres. Plus d'un : une fois que Keeper tourne, exécutez [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) sur chaque table en lecture seule. | **Santé OneUptime > ClickHouse** montre les réplicas en lecture seule et la connexion à Keeper (édition Enterprise). |

Les clés ne sont pas sur un volume : le chart les garde dans le Secret `<release>-secrets`, sauf si vous les définissez dans vos valeurs. `helm uninstall` laisse ce Secret et les volumes en place, et supprimer le namespace supprime les deux. Gardez une copie des clés hors du cluster : voir [Garder vos clés](/docs/installation/kubernetes#garder-vos-clés).

La télémétrie que les pods de l'application et ceux de l'ingestion ont acceptée et pas encore écrite dans ClickHouse n'est sur aucun volume non plus : les pods d'un Deployment ne gardent pas de disque. Quand un pod s'arrête alors que ClickHouse est absent, il remet ces lignes à un autre pod de son Deployment, qui les garde dans son propre journal et les écrit dans ClickHouse dès qu'il le peut. Un pod qui s'arrête alors qu'aucun autre ne tourne, ou qui est arrêté avant d'avoir fini, les perd.

## Ce qu'une sauvegarde peut perdre

Une restauration ramène l'instant où sa sauvegarde a été prise, et perd ce qui a été écrit après : le temps entre deux sauvegardes est ce que vous pouvez perdre, votre point de reprise. La durée d'une restauration, votre durée de reprise, dépend de la taille des données et de vos disques.

| Méthode de sauvegarde | Point de reprise : ce qu'une restauration peut perdre | Durée de reprise, indicative |
| --- | --- | --- |
| `npm run backup`, chaque nuit (Docker Compose) | Jusqu'à un jour : il s'exécute à 03:00, heure de ce serveur (`BACKUP_AT`). PostgreSQL seulement, sauf si vous sauvegardez aussi ClickHouse. Quand le serveur est perdu, il ne reste que les sauvegardes copiées hors de lui. | La copie de retour, la restauration de PostgreSQL (ci-dessous), et quelques minutes pour arrêter OneUptime et le redémarrer. |
| Les sauvegardes de l'édition Enterprise | Jusqu'au temps entre deux sauvegardes, d'une heure à une semaine (**Fréquence**), plus le temps que prend une sauvegarde. | Le téléchargement de la sauvegarde depuis votre stockage, la restauration de PostgreSQL (ci-dessous), et la restauration de ClickHouse, qui recopie sa sauvegarde. |
| Les instantanés de volume de CloudNativePG (Kubernetes) | Jusqu'au temps entre deux instantanés : un jour avec le planning de [Sauvegarder vos données](/docs/installation/kubernetes#sauvegarder-vos-données). PostgreSQL seulement. | En général quelques minutes, quelle que soit la taille : le volume du nouveau cluster est créé à partir de l'instantané. |
| Les instantanés des volumes pris par votre cloud | Jusqu'au temps entre deux instantanés. | En général quelques minutes, quelle que soit la taille : chaque volume est créé à partir de son instantané. |
| Un dump du PostgreSQL intégré au chart, pris à la main | Tout depuis le dernier que vous avez pris. | La copie de retour, la restauration de PostgreSQL (ci-dessous), et le temps d'arrêter OneUptime et de le redémarrer. |

Pour donner un ordre de grandeur, avec `pg_restore` en un seul job, comme l'exécute `npm run restore`, sur un serveur cloud chargé avec du stockage SSD et PostgreSQL 15 : les 1 200 tables de OneUptime et leurs 4 900 index, sans aucune ligne, ont pris une minute et demie, et une table de 2,5 Go avec trois index, un dump de 370 Mo, a pris une minute. Comptez donc quelques minutes, plus environ une demi-minute pour chaque Go de base de données. Les tables avec beaucoup d'index, et les disques plus lents, prennent plus de temps. Sur certains clouds, un volume créé à partir d'un instantané se lit lentement au début, jusqu'à ce que ses données aient été récupérées depuis l'instantané. Vos propres chiffres viennent d'une répétition : voir [Répéter une restauration](#répéter-une-restauration).

### Pas de restauration à un instant donné

Aucune édition de OneUptime n'a de restauration à un instant donné. Chaque méthode ci-dessus ramène l'instant où sa sauvegarde ou son instantané a été pris, jamais un instant entre deux. Pour restaurer PostgreSQL à n'importe quel instant, son journal d'écriture anticipée doit être archivé au fil de son écriture, ce que OneUptime ne met pas en place :

- **Un PostgreSQL à vous**, avec [pgBackRest](https://pgbackrest.org) ou [WAL-G](https://github.com/wal-g/wal-g) qui archive son journal d'écriture anticipée vers un stockage hors de son serveur.
- **Un PostgreSQL managé**, comme Amazon RDS, Google Cloud SQL ou Azure Database for PostgreSQL, qui garde la restauration à un instant donné pendant autant de jours que vous le choisissez. Voir [Vers un PostgreSQL managé](/docs/installation/move#vers-un-postgresql-managé).
- **CloudNativePG avec le [plugin Barman Cloud](https://cloudnative-pg.io/plugin-barman-cloud/)**, qui archive le journal d'écriture anticipée vers un stockage objet. Le chart ne le met pas en place.

ClickHouse n'a pas non plus de restauration à un instant donné : une sauvegarde ClickHouse est l'instant où elle a été prise.

### PostgreSQL et ClickHouse sont sauvegardés à des instants différents

`npm run backup` et l'édition Enterprise sauvegardent d'abord PostgreSQL, puis ClickHouse. La sauvegarde de PostgreSQL est l'instant où son dump a commencé. La sauvegarde de ClickHouse commence une fois le dump terminé, et contient chaque table telle qu'elle était quand ClickHouse l'a lue. ClickHouse contient donc un peu plus : la télémétrie et les journaux des moniteurs des minutes qu'a pris le dump, une demi-minute pour la table de 2,5 Go ci-dessus. Les instantanés de deux volumes sont aussi éloignés que les instants où ils ont été pris, sauf si votre stockage les prend ensemble. Docker Compose garde en général les deux volumes sur un seul disque, et un instantané de ce disque prend les deux au même instant.

Restaurés ensemble, les deux fonctionnent toujours ensemble : la télémétrie de ces minutes peut nommer des moniteurs, des incidents ou des services que le PostgreSQL restauré n'a pas. Restaurez PostgreSQL seul, et ClickHouse garde la télémétrie écrite depuis la sauvegarde, pour des moniteurs et des services qui n'existent peut-être plus.

## Répéter une restauration

Tant qu'une sauvegarde n'a pas été restaurée, vous ne savez pas qu'elle peut l'être. Restaurez-en une là où elle ne remplace rien, vérifiez ce qu'elle contient, et chronométrez-la : ce temps est l'essentiel de votre durée de reprise. Faites-le une fois que vos sauvegardes tournent, après chaque mise à niveau majeure, et tous les quelques mois.

### Répéter sur Docker Compose

`npm run restore` restaure dans une base de données d'un autre nom pendant que OneUptime continue de tourner sur la sienne. Exécutez-le sans `--with-clickhouse`, qui remplacerait les tables de ClickHouse. Entre deux répétitions, `npm run backup -- --verify`, ou `BACKUP_VERIFY=weekly` dans `config.env`, restaure le dump dans un PostgreSQL temporaire et indique s'il se restaure : voir [Vérifier qu'une sauvegarde se restaure](/docs/installation/docker-compose#vérifier-quune-sauvegarde-se-restaure).

:::steps
#### Diriger la restauration vers une base temporaire

Dans `config.env`, réglez `DATABASE_RESTORE_NAME` sur une base de données qui n'existe pas :

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### Y restaurer la sauvegarde la plus récente

```bash
time npm run restore
```

Avant qu'il ne pose la question, vérifiez qu'il nomme `oneuptimedb_rehearsal` comme base de données cible. Il vérifie que l'`ENCRYPTION_SECRET` de `config.env` est la clé avec laquelle la sauvegarde a été faite (avec `ENCRYPTION_SECRET_FILE` défini, il ne le peut pas, et le dit), restaure la sauvegarde dans `oneuptimedb_rehearsal`, et laisse OneUptime tourner. Pour répéter avec la copie sortie du serveur, mettez-la d'abord dans le dossier `Backups`, et nommez-la : `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Vérifier ce que contient la base temporaire

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

Les nombres sont ceux du jour où la sauvegarde a été faite.

#### Supprimer la base temporaire

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Remettez ensuite `DATABASE_RESTORE_NAME` à `oneuptimedb` dans `config.env`, ou à votre `DATABASE_NAME` si vous l'avez changé.
:::

Une fois par an, répétez la perte du serveur entier : sur un autre serveur, suivez [De Docker Compose à Docker Compose](/docs/installation/move#de-docker-compose-à-docker-compose) avec seulement ce que vous gardez hors du serveur.

### Répéter les sauvegardes de l'édition Enterprise

Répétez sur une installation de préproduction, jamais en production : une restauration remplace les données de l'installation sur laquelle elle s'exécute. La préproduction restaure la sauvegarde depuis un stockage à part : elle garde donc ses propres paramètres de sauvegarde et ne sauvegarde jamais dans votre stockage de production. Entre deux répétitions, l'[exercice de restauration](/docs/installation/backups#exercices-de-restauration) hebdomadaire restaure la sauvegarde la plus récente dans des bases temporaires à côté des bases actives, et Configuration du serveur montre quand un exercice a réussi pour la dernière fois.

:::steps
#### Copier une sauvegarde vers un stockage à part

Choisissez une sauvegarde en production, par exemple la plus récente dans **Paramètres → Sauvegardes**, et copiez son dossier, `oneuptime/backups/<backup>/` avec tout ce qu'il contient, depuis votre destination vers un bucket ou un conteneur qui ne sert à rien d'autre, au même chemin. L'installation de préproduction lit et écrit alors là, jamais dans vos sauvegardes de production.

#### Installer un OneUptime de préproduction

Installez l'édition Enterprise sur un autre serveur ou cluster, à la version qui a fait la sauvegarde ou à une version plus récente, avec l'`ENCRYPTION_SECRET` de production (voir [Déplacer OneUptime](/docs/installation/move)). Une restauration n'a besoin d'aucune licence : une nouvelle installation en période d'essai peut donc restaurer.

#### Restaurer la sauvegarde en préproduction

Dans **Paramètres → Sauvegardes** en préproduction, configurez son bucket à part comme destination. La sauvegarde y est listée : restaurez-la comme l'indique [Restaurer une sauvegarde](/docs/installation/backups#restaurer-une-sauvegarde), et notez combien de temps cela prend.

#### Vérifier la préproduction, puis la supprimer

Connectez-vous avec un compte de production, retrouvez vos moniteurs, et ouvrez **Santé OneUptime** : il ne liste aucun constat **Secret de chiffrement**. La restauration a gardé les propres paramètres de sauvegarde de la préproduction : elle n'a donc jamais sauvegardé dans votre stockage de production. Désinstallez-la, et supprimez son bucket.
:::

### Répéter sur Kubernetes

- **Le PostgreSQL intégré :** restaurez un dump dans une nouvelle base de données à côté de celle de OneUptime, qui continue de tourner : exécutez les étapes 2 et 3 de [Restaurer le PostgreSQL intégré à partir d'un dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump), vérifiez les lignes, puis supprimez la nouvelle base.
- **CloudNativePG :** restaurez un instantané de volume dans un cluster à part, à côté de celui de OneUptime : exécutez les étapes 1 et 2 de [Restaurer le cluster CloudNativePG à partir d'un instantané de volume](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot), comparez ses données avec celles de OneUptime, puis supprimez ce cluster : `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Garder ceci hors du serveur

Une copie sur le propre disque du serveur est perdue avec ce disque. Gardez ceci ailleurs, par exemple dans une autre région ou un autre compte cloud :

- **Les sauvegardes.** Sur Docker Compose, `BACKUP_OFFSITE_DESTINATION` copie chacune d'elles hors du serveur : voir [Copier les sauvegardes hors du serveur](/docs/installation/docker-compose#copier-les-sauvegardes-hors-du-serveur). L'édition Enterprise écrit ses sauvegardes dans le stockage que vous choisissez : choisissez un stockage qui n'est pas sur le même serveur ou cluster. Gardez les instantanés de votre cloud dans une autre région ou un autre compte quand votre cloud le permet.
- **Les clés.** Sur Docker Compose, `config.env` : `BACKUP_OFFSITE_INCLUDE_CONFIG=true` le copie à côté de chaque sauvegarde, chiffré avec une phrase secrète que vous gardez ailleurs, comme dans un gestionnaire de mots de passe. Une clé que OneUptime lit depuis un fichier (voir [Lire les secrets depuis des fichiers](/docs/self-hosted/hardening#lire-les-secrets-depuis-des-fichiers)) n'est pas dans cette copie : gardez aussi le fichier. Sur Kubernetes, vos valeurs et le Secret `<release>-secrets` : voir [Copier les valeurs et les clés](/docs/installation/move#copier-les-valeurs-et-les-clés). Sans `ENCRYPTION_SECRET`, OneUptime ne démarre pas sur une base de données restaurée.
- **La destination des sauvegardes.** Sur l'édition Enterprise, le bucket, sa région ou son point de terminaison, et une clé qui peut le lire. OneUptime les stocke dans la base de données que restaurent les sauvegardes : une nouvelle installation en a donc besoin d'ailleurs pour trouver les sauvegardes.
- **La licence.** Gardez votre clé de licence : une base de données restaurée ramène sa licence, et une nouvelle, vide, a besoin de la clé pour s'activer. Un jeton de licence hors ligne ne fonctionne que sur l'installation pour laquelle il a été émis. Voir [Licences](/docs/self-hosted/enterprise#licences).

### Continuité de la licence Enterprise hors ligne lors d'une reprise après sinistre

L'`instanceId` d'une installation Enterprise se trouve dans PostgreSQL (`GlobalConfig`), et chaque jeton de licence hors ligne signé est lié à cet `instanceId` :

- Restauration à froid (sauvegarde ou instantané PostgreSQL) : restaurer PostgreSQL sur un serveur ou un cluster de remplacement rétablit l'`instanceId` d'origine. Le jeton de licence hors ligne de production (qu'il soit restauré dans PostgreSQL ou monté via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) reste valide dès la fin de la restauration.
- Secours tiède, ou « warm standby » (base de données PostgreSQL distincte et vide) : une installation de secours initialisée à partir de zéro génère un autre `instanceId`. Donnez-lui son propre jeton hors ligne si elle fonctionne avant le basculement, ou faites-la pointer vers une copie répliquée ou restaurée du PostgreSQL de production, pour qu'elle hérite de l'`instanceId` de la production quand elle est promue.
- Voir [Licences hors ligne déclaratives avec GitOps](/docs/self-hosted/enterprise#licences-hors-ligne-déclaratives-avec-gitops) pour le renouvellement du Secret Kubernetes et les jetons hors production.

## Quand activer VALKEY_APPEND_ONLY

Rarement, et seulement là où un Valkey fonctionne : sur Kubernetes, ou sur Docker Compose avec `ha` dans `COMPOSE_PROFILES`. Sans lui, le réglage ne fait rien. Valkey contient le cache de OneUptime, ainsi que des compteurs et des verrous de courte durée. Tel qu'il est livré, il ne garde rien sur le disque : un redémarrage, dû à celui du serveur, à une mise à jour de son image ou à un plantage, le vide, et OneUptime le remplit de nouveau au fil de l'eau. Les tâches en attente d'exécution sont dans PostgreSQL, donc aucune n'est perdue.

Activez-le pour conserver les compteurs, comme ceux des limites de débit, après un redémarrage. Avec Docker Compose, définissez-le dans `config.env`, puis lancez `npm start` :

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Valkey écrit alors un fichier en ajout seul dans son volume, avec au plus une seconde de retard. Ce fichier occupe de l'espace disque jusqu'à environ `VALKEY_MAX_MEMORY`, et de la mémoire pour la copie que Valkey fait quand il le réécrit. Sur Kubernetes, `valkey.master.persistence.enabled: true` fait de même.

Quand Valkey ne peut pas écrire son fichier, **Santé OneUptime** liste **Persistance Valkey** (`valkey-persistence-failed`).

## Étapes suivantes

:::cards
- [Sauvegarder et restaurer](/docs/installation/docker-compose#sauvegarder-et-restaurer): `npm run backup` et `npm run restore` sur Docker Compose.
- [Sauvegardes](/docs/installation/backups): Les sauvegardes de l'édition Enterprise, selon un planning, vers un stockage à vous.
- [Déplacer OneUptime](/docs/installation/move): Restaurer une installation sur un nouveau serveur ou cluster.
:::
