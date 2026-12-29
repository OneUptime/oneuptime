# Dimensionnement et planification de la capacité

Planifiez le CPU, la mémoire et le disque d'un OneUptime auto-hébergé sur Kubernetes avec le [chart Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime). Dimensionnez séparément les trois bases de données – **ClickHouse**, **PostgreSQL** et **Valkey** – et l'application, partez de l'un des paliers ci-dessous, puis ajustez dès que vous avez de vrais chiffres.

> [!IMPORTANT]
> Les valeurs par défaut du chart ne sont pas un dimensionnement de production. Sans profil `scale`, les services qu'il exécute demandent **peu de CPU et de mémoire**, environ 2 CPU et 4 GiB en tout, et PostgreSQL et ClickHouse ne reçoivent aucune limite de mémoire et de petits volumes de **25 Gi**, pour que le chart s'installe sur n'importe quel cluster. Au-delà d'un essai, définissez le profil `scale` et les volumes que les [paliers de départ](#paliers-de-départ) donnent pour votre télémétrie.

Vous utilisez plutôt l'installation Docker Compose sur un seul serveur ? Son dimensionnement est plus simple : voir les [exigences](/docs/installation/docker-compose#prérequis) (16 Go de mémoire, 8 cœurs et 400 Go de disque recommandés).

:::cards
- [Ce qui fait grossir chaque base](#ce-qui-fait-grossir-chaque-base): Trois bases qui grossissent avec trois choses différentes.
- [Paliers de départ](#paliers-de-départ): Le profil `scale` et les volumes pour votre télémétrie.
- [Haute disponibilité](#haute-disponibilité): Réplicas et basculement pour chaque base.
- [Rétention](#la-rétention-et-son-effet-sur-le-stockage): Le paramètre qui multiplie votre disque.
:::

## Dimensionner votre installation

:::steps
1. Déterminez la quantité de télémétrie que vous envoyez : les Go de journaux, de métriques et de traces par jour. Mesurez-la sur une petite installation si vous le pouvez.
2. Décidez combien de jours la conserver. La rétention multiplie le disque de ClickHouse (voir [Rétention](#la-rétention-et-son-effet-sur-le-stockage)).
3. Calculez le disque de ClickHouse avec la [formule de stockage](#formule-de-stockage), puis ceux de PostgreSQL et de Valkey d'après leurs propres sections.
4. Trouvez votre télémétrie et votre rétention dans les [paliers de départ](#paliers-de-départ), et définissez dans vos valeurs Helm le profil `scale` et les volumes qu'ils donnent.
5. Activez la [haute disponibilité](#haute-disponibilité) pour les bases qui en ont besoin, puis surveillez l'utilisation réelle et ajustez.
:::

## Ce qui fait grossir chaque base

OneUptime a besoin de trois bases de données en production. Chacune grossit avec quelque chose de différent : dimensionnez-les indépendamment.

```mermaid title="Ce qui fait grossir chaque base"
flowchart TB
    Tel["Journaux,<br/>métriques,<br/>traces"] -->|"débit d'ingestion<br/>× rétention"| CH[("ClickHouse")]
    State["Moniteurs,<br/>incidents,<br/>utilisateurs,<br/>files de tâches"] -->|"nombre<br/>d'entités,<br/>historique<br/>et tâches"| PG[("PostgreSQL")]
    Work["Cache,<br/>compteurs,<br/>verrous"] -->|"activité"| VK[("Valkey")]
```

| Base | Ce qu'elle stocke | Ce qui détermine sa taille |
| --- | --- | --- |
| **ClickHouse** | Toute la télémétrie – journaux, métriques, traces, exceptions, profils | La télémétrie : **débit d'ingestion × rétention**. C'est environ 95 % de votre stockage et le coût principal. |
| **PostgreSQL** | La configuration et l'état – moniteurs, incidents, alertes, utilisateurs, équipes, projets, flux de travail, pages de statut, tableaux de bord. Les files des tâches en arrière-plan | **Le nombre d'entités et l'historique**, pas le volume de télémétrie. Croît lentement. Ses écritures croissent avec les tâches. |
| **Valkey** | Cache, compteurs, verrous et mises à jour en direct | **L'activité** : requêtes, connexions et pages ouvertes en même temps. Limité par la mémoire et modeste. Pas une source de vérité. |

OneUptime n'a jamais besoin d'un stockage objet (S3, MinIO) pour fonctionner. Avec le chart Helm, ClickHouse peut garder l'ancienne télémétrie dans un bucket S3, GCS ou Azure à vous, comme niveau froid : voir [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Les sauvegardes vers un stockage objet ont aussi besoin d'un bucket : le plugin Barman Cloud pour CloudNativePG, ou [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) pour ClickHouse. La sauvegarde CloudNativePG propre au chart (`postgresOperator.cnpg.backup`) prend des instantanés de volume et ne nécessite aucun stockage objet. CloudNativePG ne supprime jamais les anciens instantanés : nettoyez-les vous-même, sinon ils ne cessent de s'accumuler.

## ClickHouse – le facteur principal

Presque tout votre stockage et une grande partie de votre mémoire vont à ClickHouse, car chaque ligne de journal, point de métrique, span de trace et exception s'y trouve.

### Formule de stockage

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

Le jour de plus est sur le disque avant la suppression de chaque minuit (voir [Rétention](#la-rétention-et-son-effet-sur-le-stockage)). La compression dépend du signal ; les [paliers de départ](#paliers-de-départ) prennent 3, un mélange de journaux et de métriques :

| Signal | Compression typique | Ce qui la fait varier |
| --- | --- | --- |
| Journaux | Environ 5:1 | Les journaux se compressent bien. |
| Métriques | Environ 2:1 | Une forte **cardinalité** des labels gonfle le disque et la mémoire plus vite que le volume brut. Gardez une cardinalité de labels faible. |
| Traces | Entre les deux | Les attributs de span que vous envoyez. |

### Exemple chiffré

Une flotte de **10 clusters**, chacun avec environ 10 nœuds et 100 pods qui journalisent au niveau INFO, produit en gros **50 à 150 Go de journaux bruts par cluster sur 30 jours** (environ 1,7 à 5 Go par jour et par cluster). Pour toute la flotte, avec les métriques et les traces et après compression, prévoyez en gros **5 à 15 Go de télémétrie compressée par jour**.

| Rétention | Un seul réplica | 2 réplicas + 30 % de marge |
| --- | --- | --- |
| 30 jours | ~150–450 Go | **~0,4–1,2 To** |
| 90 jours | ~0,45–1,35 To | **~1,2–3,5 To** |

Le stockage croît **linéairement avec la rétention** : une fenêtre de 90 jours coûte environ trois fois une fenêtre de 30 jours.

Une fois le serveur en marche, **Admin Dashboard → Santé OneUptime → Capacité** indique le taux de remplissage du disque de ClickHouse, ses 30 derniers jours et quand il sera plein, et les administrateurs principaux reçoivent un e-mail à 80 %, ou dès qu'il est prévu qu'il soit plein dans les 14 jours, puis de nouveau à 90 %. Voir [Disque ClickHouse](/docs/self-hosted/clickhouse-disk).

### Mémoire et type de disque

- **Utilisez du NVMe ou du SSD.** La télémétrie est très orientée écriture, avec des rafales de lectures d'agrégation ; ClickHouse peine sur des disques rotatifs.
- **Donnez beaucoup de mémoire à ClickHouse.** Les requêtes d'agrégation consomment beaucoup de mémoire. En règle générale, dimensionnez la mémoire à 25–50 % de vos données compressées *chaudes* (interrogées récemment), avec un plancher pratique de 16 Go pour toute vraie flotte de production.
- **Surveillez la cardinalité des métriques.** C'est le plus gros levier à lui seul sur la mémoire et le disque de ClickHouse. Imposez des conventions de labels à faible cardinalité là où vous collectez les métriques, et surveillez le nombre de séries actives.

## PostgreSQL – configuration et état

PostgreSQL stocke votre configuration et votre état opérationnel, pas la télémétrie : il croît lentement et reste petit à côté de ClickHouse. Même les grandes installations se situent généralement dans les dizaines de Go. Le volume par défaut de **25 Gi** suffit pour les petites installations ; prévoyez 50 à 100 Go pour les plus grandes, avec de la marge pour l'historique des incidents et des alertes.

Il contient aussi les files des tâches en arrière-plan de OneUptime : les résultats des sondes, les alertes d'astreinte, les notifications, les flux de travail et les tâches planifiées. Chaque tâche est une ligne écrite quand elle est mise en file, modifiée quand un worker la prend et quand elle se termine, puis supprimée plus tard. Les écritures de PostgreSQL croissent donc avec le nombre de vérifications que font vos moniteurs : placez-le sur un SSD. Chaque serveur qui traite les files garde aussi une connexion ouverte, par laquelle il apprend l'arrivée de nouvelles tâches. Tant que les workers suivent, les files prennent peu de place, car chacune ne garde que ses dernières tâches terminées. Quand ils prennent du retard, ou qu'aucun serveur ne traite une file, ses tâches s'accumulent sur le disque de PostgreSQL jusqu'à leur exécution : voir [Quand aucun serveur ne traite les files d'attente](/docs/self-hosted/architecture#quand-aucun-serveur-ne-traite-les-files-dattente).

Les incidents et les alertes résolus restent jusqu'à ce que chaque projet choisisse combien de temps les conserver. Pour soumettre tous les projets à une limite, réglez **Conserver au maximum** dans **Admin Dashboard → Paramètres → Serveur → Rétention des données** : voir [Une limite pour tout le serveur](/docs/incidents/settings#une-limite-pour-tout-le-serveur).

Avec de nombreux réplicas d'app, de workers et de sondes, les connexions à la base peuvent manquer avant le stockage. Chaque pod ouvre jusqu'à 50 connexions par défaut, et le PostgreSQL fourni en accepte 500. Le chart inclut justement pour cela un pooler de connexions **PgBouncer** facultatif (`pgbouncer.enabled`) : activez-le pour les installations avec de nombreux réplicas.

## Valkey – cache, compteurs et verrous

La couche de cache exécute [Valkey](https://valkey.io), le fork de Redis 7.2 sous licence BSD, comme cache, et pour des compteurs comme ceux des limites de débit, des verrous et les mises à jour en direct. N'importe quel serveur compatible avec le protocole Redis peut le remplacer, et le dimensionnement ci-dessous s'applique dans les deux cas. Il est **limité par la mémoire**, et la persistance est **désactivée par défaut** : ce n'est pas une source de vérité et il peut être reconstruit. Les tâches en arrière-plan attendent dans PostgreSQL, donc leur accumulation ne le remplit pas ; 2 à 8 Go de mémoire suffisent pour la plupart des installations. Le chart lui donne une limite de mémoire de 4 Gi et plafonne ses données à 75 % de celle-ci, soit 3 GiB (`valkey.maxmemory`), où il refuse les écritures. Sa politique d'éviction est `noeviction` : surveillez sa mémoire, car une fois qu'elle est pleine, personne ne peut se connecter.

## Calcul de l'application

Au-delà des bases de données, dimensionnez les charges de travail sans état. Tant que vous ne définissez pas leurs `resources`, chacune s'exécute avec **de petites requêtes et une limite de mémoire** : 4 Gi pour l'app, chaque sonde et son `browser-runner`, 3 Gi pour les workers et le telemetry writer, et 2 Gi pour la passerelle d'entrée, sans limite de CPU. Ce que vous définissez dans les `resources` d'une charge de travail remplace tout cela : définissez donc ses requêtes et sa limite ensemble. Chacune s'exécute avec un réplica, sauf le telemetry writer, qui en a deux.

| Charge de travail | Clé des valeurs | Croît avec |
| --- | --- | --- |
| App : tableau de bord, API et ingestion | `app` | Les utilisateurs, les appels API et la télémétrie entrante |
| Workers, quand ils sont séparés de l'app | `worker` | La télémétrie et le traitement des tâches de fond |
| Sondes | `probes` | Le nombre de moniteurs actifs |
| Passerelle d'entrée | `nginx` | Le volume de requêtes |
| Telemetry writer, quand il est activé | `telemetryWriter` | Pas avec la charge : il regroupe chaque insertion de télémétrie dans ClickHouse, il se dimensionne donc selon ce que ClickHouse peut absorber |

La limite de mémoire de son conteneur (`resources.limits.memory`) est le maximum que chacune peut utiliser : Kubernetes arrête et redémarre celle à qui il en faut plus. Relevez la limite pour lui donner plus de mémoire. Aucune n'exécute plus Node.js : il n'y a pas de tas à dimensionner, et `NODE_OPTIONS` ne change rien.

Le chart intègre **KEDA**, pour que l'app, les workers, les sondes et l'agent Runbook global puissent s'adapter à leur file d'attente. Activez `keda.enabled` en même temps que le `keda.enabled` propre à chaque service (par exemple `app.keda.enabled`). Avec un profil `scale`, `keda.enabled` suffit à lui seul pour les workers, les workers critiques, le telemetry writer et la couche d'ingestion que le profil exécute : leur propre `keda.enabled` est livré sans valeur, et `false` en tient un à l'écart de KEDA. Sur un cluster qui n'a pas encore KEDA, la même installation l'apporte : voir le [guide KEDA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md) du chart. Les services que KEDA ne gère pas peuvent utiliser à la place un autoscaler fondé sur le CPU ou la mémoire (`autoscaling`).

Vous n'avez pas à mettre en place de sessions persistantes (sticky sessions) pour les réplicas de l'app. Une page ouvre ses mises à jour en direct sous la forme d'un seul WebSocket : une seule requête, après laquelle la connexion reste sur le pod de l'app qui y a répondu. Sur un réseau qui bloque les WebSockets, le navigateur se replie sur le long polling HTTP, dont toutes les requêtes doivent atteindre le même pod de l'app, et la passerelle d'entrée les garde sur un seul : sa réponse à la première pose le cookie `oneuptime_realtime_route`, qui désigne le pod de l'app qui a répondu, et les requêtes suivantes de la page vont à ce pod tant qu'il tourne. Elle le fait par ses pools de connexions vers l'app : avec `nginx.upstreamKeepalive.enabled: false`, elle envoie chaque requête à n'importe quel pod de l'app, et le long polling ne fonctionne qu'avec un seul réplica de l'app. Si votre propre contrôleur d'ingress envoie les requêtes à l'app à la place de la passerelle (`nginx.enabled: false`), donnez-y à `/realtime` une affinité par cookie.

## Faire tourner de nombreux moniteurs

Chaque worker de chaque sonde demande aux pods de l'application, par lots, les moniteurs à vérifier, et chaque moniteur à vérifier va à exactement l'un d'eux. Tous les moniteurs vérifiés chaque minute arrivent à échéance ensemble au début de chaque minute : ce qui compte, c'est la vitesse à laquelle les moniteurs d'une minute entière sont distribués. Ceux vérifiés moins souvent ont chacun leur propre minute dans leur intervalle, si bien qu'une minute n'en apporte qu'une partie : voir [Quand les sondes vérifient](/docs/monitor/criteria-and-statuses#quand-les-sondes-vérifient). Les chiffres ci-dessous ont été mesurés avant cela, avec 39 700 moniteurs (28 200 vérifiés chaque minute et 11 500 toutes les cinq minutes, tous dans la même), sur une sonde de 20 réplicas, chaque requête à la base de données étant rendue 50 ou 100 ms plus lente que sur une machine au repos, comme sur une base chargée.

### Distribuer les moniteurs par lots plus grands

Portez la limite de récupération de chaque sonde (`monitorFetchLimit` dans le chart Helm, `PROBE_MONITOR_FETCH_LIMIT` ailleurs) de 10 à 50. Chaque requête distribue alors cinq fois plus de moniteurs pour à peu près le même coût. Avec trois pods de l'application et des requêtes plus lentes de 50 ms, les 28 200 moniteurs de chaque minute ont été distribués en 19 secondes, contre 44 avec une limite de 10, et les 39 700 qui arrivent à échéance toutes les cinq minutes en 19 secondes, contre 57. Un réplica de sonde exécute alors jusqu'à workers × limite de récupération vérifications à la fois, 150 avec 3 workers : donnez-lui la mémoire nécessaire, ou ajoutez des réplicas.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### Garder la limite de planification par défaut

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) est le nombre de requêtes de sondes que chaque pod de l'application traite à la fois : un cinquième de son pool de connexions à la base de données, 10 sur 50. Chaque pod a la sienne, donc les pods de l'application que vous ajoutez apportent la leur. Avec les 39 700 moniteurs à vérifier en même temps et des requêtes plus lentes de 100 ms, une sonde a reçu 313 moniteurs par seconde d'un pod de l'application, 659 de trois et 763 de six, et porter la limite à 20 a ajouté 7 %. Une sonde seule peut occuper toutes les places d'un pod, et les sondes en concurrence se les partagent équitablement. Les exécutions de Test Monitor ont 2 places à elles, si bien qu'un test atteint une sonde dans son intervalle de dix secondes, quelle que soit la charge des moniteurs. N'augmentez la limite que si des requêtes de sondes attendent sans cesse une place alors que la base de données a de la marge, et augmentez avec elle le pool de connexions du pod.

### Une sonde ou plusieurs

Placez chaque moniteur sur les sondes depuis lesquelles il doit vérifier. Chaque moniteur à vérifier va à un seul réplica de sa sonde, quel que soit le nombre de réplicas qui demandent en même temps : une sonde avec de nombreux réplicas suit donc aussi bien que de nombreuses sondes. Quand des moniteurs sont en retard alors qu'aucune requête n'attend de place, ce sont les sondes qui manquent : ajoutez des réplicas, ou laissez KEDA mettre chaque sonde à l'échelle selon ses moniteurs à vérifier.

### Mettre à l'échelle selon ce qu'attendent les sondes

`/metrics/probe-scheduling`, sur le port de l'application, additionne la vue de chaque pod de l'application sur la dernière minute. Mettez les pods de l'application à l'échelle selon son `queueDepth` avec KEDA, en plus du CPU et de la mémoire, et alertez quand des moniteurs sont distribués en retard :

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| Champ | Ce qu'il indique |
| --- | --- |
| `queueDepth` | Les requêtes de sondes qui attendent une place en ce moment, sur tous les pods de l'application. Au-dessus de 0 pendant plusieurs minutes : ajoutez des pods de l'application. |
| `slotWaitP95Ms` | Combien de temps les requêtes ont attendu une place, sur le pod de l'application le plus chargé. |
| `refusalsPerMinute` | Les requêtes de sondes auxquelles le serveur a répondu qu'il était occupé. |
| `reconnectsAskedPerMinute` | Les réponses qui ont demandé à la connexion d'une sonde de se reconnecter, pour que sa requête suivante puisse aller vers un autre pod de l'application : quelques-unes par seconde tant qu'un pod de l'application est débordé. Au-dessus de 0 pendant plusieurs minutes : ajoutez des pods de l'application. |
| `dispatchLagP95Seconds` | Le retard avec lequel les moniteurs ont été distribués, après le moment où leur intervalle les rendait à vérifier. Proche de votre intervalle le plus court alors qu'aucune requête n'attend : ajoutez des réplicas de sonde. |
| `monitorsLateByAnIntervalPerMinute` | Les moniteurs distribués avec un intervalle entier de retard : des vérifications manquées. |
| `monitorTestWaitP95Seconds` | Combien de temps les exécutions de Test Monitor ont attendu une sonde. |

## Paliers de départ

Trouvez la quantité de télémétrie que vous envoyez par jour et la durée pendant laquelle vous la gardez, puis définissez dans vos valeurs Helm le profil `scale` et les volumes de la ligne. Un volume marqué « celui du profil » est celui que le profil donne à une nouvelle installation ; définissez les autres vous-même, avec `clickhouse.persistence.size` et `postgresql.primary.persistence.size`. La [page de dimensionnement](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) du chart Helm contient le même tableau, avec tout ce que chaque profil exécute.

| Télémétrie par jour, avant compression | Conservée pendant | `scale` | Volume ClickHouse | Volume PostgreSQL | Requêtes des pods, au moins | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Jusqu'à 7 Go | 15 jours | `small` | 50Gi, celui du profil | 25Gi, celui du profil | 2,0 CPU, 4,1 GiB | `docker-compose.yml` |
| Jusqu'à 7 Go | 30 jours | `small` | 100Gi | 25Gi, celui du profil | 2,0 CPU, 4,1 GiB | `docker-compose.yml` |
| Jusqu'à 30 Go | 15 jours | `medium` | 200Gi, celui du profil | 100Gi, celui du profil | 9,9 CPU, 19,8 GiB | `docker-compose.yml` et `docker-compose.scale.yml` |
| Jusqu'à 30 Go | 30 jours | `medium` | 400Gi | 100Gi, celui du profil | 9,9 CPU, 19,8 GiB | `docker-compose.yml` et `docker-compose.scale.yml` |
| Jusqu'à 30 Go | 90 jours | `medium` | 1200Gi | 100Gi, celui du profil | 9,9 CPU, 19,8 GiB | `docker-compose.yml` et `docker-compose.scale.yml` |
| Jusqu'à 100 Go | 30 jours | `large` | 1Ti sur chacun des 2 shards, celui du profil | 500Gi, celui du profil | 44,3 CPU, 131,3 GiB | Aucun |
| Jusqu'à 100 Go | 90 jours | `large` | 2Ti sur chacun des 2 shards | 500Gi, celui du profil | 44,3 CPU, 131,3 GiB | Aucun |
| Jusqu'à 400 Go | 90 jours | `petabyte` | 4Ti sur chacun des 4 shards, celui du profil | 2Ti, celui du profil | 119,0 CPU, 348,0 GiB | Aucun |

Les volumes de ClickHouse viennent de la [formule de stockage](#formule-de-stockage), pas d'une installation mesurée : surveillez votre propre disque et ajustez, comme le dit [Mesurer avant de s'engager](#mesurer-avant-de-sengager). Les lignes `large` et `petabyte` exigent `highAvailability: true` sur une nouvelle installation : ClickHouse s'exécute alors sur l'opérateur Altinity, avec les shards du profil et deux réplicas de chacun. Leurs volumes sont ceux de chaque réplica, définis avec `clickhouseOperator.altinity.persistence.size`, et ceux de PostgreSQL avec `postgresOperator.cnpg.persistence.size`.

Les requêtes sont ce que demandent les pods de OneUptime et les bases de données intégrées avec leur plus petit nombre de pods, avant que l'autoscaling n'en ajoute. Avec `highAvailability`, les opérateurs exécutent les bases de données dans davantage de pods, qui demandent chacun leur part : trois instances PostgreSQL, deux réplicas de chaque shard ClickHouse et trois nœuds ClickHouse Keeper. Docker Compose exécute tout sur un seul serveur : il va donc jusqu'à `medium`, avec les fichiers que nomme la ligne (voir [Docker Compose](/docs/installation/docker-compose)).

Un profil ne dimensionne que les nouveaux volumes. Pour une installation qui a déjà ses volumes, définissez la taille plus grande et exécutez `helm upgrade` : le chart agrandit chaque volume sur place, là où sa classe de stockage le permet.

Chaque pod qui reçoit de la télémétrie l'écrit aussi dans un journal sur le disque de son nœud jusqu'à ce que ClickHouse l'ait stockée. Si les nœuds ont des disques petits ou lents, donnez un volume à ce journal : définissez `telemetryWal.volume` du chart sur `claim`, avec une `telemetryWal.storageClass` plus rapide, ou sur `memory`. La [page de configuration](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log) du chart les compare.

Ces paliers dimensionnent le backend de OneUptime. L'agent que vous installez sur chaque cluster surveillé est traité sur la page [Agent Kubernetes](/docs/telemetry/kubernetes-agent), qui montre aussi comment réduire le volume de données qu'il envoie.

## Haute disponibilité

Les bases de données intégrées au chart s'exécutent par défaut en **instances uniques**, sous chaque profil `scale`. Sur une nouvelle installation, `highAvailability: true` rend PostgreSQL et ClickHouse hautement disponibles en un seul réglage :

| Base | Pour la haute disponibilité |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` l'exécute sur l'opérateur [CloudNativePG](https://cloudnative-pg.io) fourni (`postgresOperator.cnpg.enabled`) avec **3 instances** (`postgresOperator.cnpg.instances`) : un primaire et deux réplicas en attente active, avec basculement automatique. |
| **ClickHouse** | `highAvailability: true` l'exécute sur l'opérateur [Altinity](https://github.com/Altinity/clickhouse-operator) fourni (`clickhouseOperator.altinity.enabled`) avec **au moins 2 réplicas par shard** (`clickhouseOperator.altinity.cluster.replicasCount`). Son ClickHouse Keeper fourni s'exécute sur **3 nœuds** pour le quorum. Ajoutez des shards (`shardsCount`) dès que le disque ou la mémoire d'un nœud devient la limite. |
| **Valkey** | Le chart ne réplique pas Valkey : le cache reste un **pod unique**. Pour un cache qui bascule en cas de panne, faites pointer OneUptime vers un Redis ou un Valkey à vous avec Sentinel (`externalValkey.sentinel`), ou vers le point de terminaison principal d'un service managé (`externalValkey`), pas vers un point de terminaison en mode cluster. |

> [!WARNING]
> `highAvailability: true` ne déplace aucune donnée. Sur une installation existante, les bases à instance unique restent où elles sont, et les notes d'installation affichent la mise à niveau qui déplace chacune sur son opérateur, comme le décrivent les guides du chart – pour [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) et pour [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). Activer vous-même l'un ou l'autre opérateur démarrerait une nouvelle base vide : le chart le refuse donc tant que les données ne sont pas déplacées.

## La rétention et son effet sur le stockage

La rétention de la télémétrie est un **TTL ClickHouse compté en jours**. Chaque édition dispose de la valeur par défaut du projet, sous **Paramètres du projet > Télémétrie & APM > Rétention des données** (**Conservation par défaut (jours)**) ; quand rien n'est défini, elle est de 15 jours. L'[Enterprise Edition](/docs/self-hosted/enterprise) ajoute des remplacements : par signal (journaux, traces, métriques, profils), par sévérité de journal et statut de trace, et par service ou ressource.

Les journaux, les métriques, les traces, les exceptions et les profils sont supprimés une journée à la fois, au premier minuit (heure du serveur ClickHouse) après la fin de leur rétention, ce qui évite à ClickHouse de réécrire chaque journée toutes les quelques heures pendant qu'elle expire. Chaque rétention suit son propre cours : les traces en erreur conservées 90 jours ne gardent pas sur le disque le reste des traces de leur journée. Juste avant minuit, jusqu'à un jour de plus que la fenêtre de rétention reste encore sur le disque : dimensionnez les journaux, les métriques, les traces, les exceptions et les profils pour **jours de rétention + 1**.

Comme la rétention multiplie le stockage de ClickHouse, décidez-la avant de dimensionner le disque. Pour garder l'ancienne télémétrie sur un stockage moins cher, le chart Helm peut la déplacer vers un bucket S3, GCS ou Azure à vous à mesure que ClickHouse remplit son volume : voir [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Pour une rétention de conformité sur plusieurs années, allongez la fenêtre de rétention et dimensionnez le stockage de ClickHouse, ou son bucket, en conséquence, ou exportez vers une archive externe de votre choix.

## Mesurer avant de s'engager

Le volume de télémétrie varie énormément selon la verbosité des journaux des applications, le nombre de namespaces, l'intervalle de collecte et l'activation éventuelle de journaux DEBUG quelque part. Considérez les paliers ci-dessus comme des points de départ : **collectez depuis votre environnement pendant au moins quatre semaines**, mesurez les Go réels par jour pour chaque signal, puis dimensionnez la rétention et le stockage à partir de données réelles.

Une fois OneUptime en marche, **Tableau de bord admin → Santé OneUptime → Capacité** mesure cela pour vous, sous **Plan de capacité**. Il additionne la télémétrie de chacun des 30 derniers jours, calcule le niveau auquel le disque de ClickHouse se stabilise, et lit les vérifications de capacité. Les paliers ci-dessus disent par où commencer, pas le maximum qu'un profil supporte. Le plan ne s'y fie que là où aucun profil n'a été choisi ; il en nomme un plus grand dès que quelque chose manque de marge sur le serveur : une limite presque atteinte, ou de la télémétrie refusée parce qu'elle arrive plus vite que ClickHouse ne l'enregistre. Il indique ce qu'il a mesuré et sur quels jours, et affiche la modification : sur Kubernetes, un `helm upgrade` qui définit `scale` et, quand le volume de ClickHouse n'a pas la place pour une fois et demie le niveau auquel ses données se stabilisent, la taille du volume ; sur Docker Compose, les lignes de `config.env` à ajouter avant `npm start`.

## Étapes suivantes

:::cards
- [Docker Compose](/docs/installation/docker-compose): Les exigences d'une installation sur un seul serveur.
- [Architecture auto-hébergée](/docs/self-hosted/architecture): Comment les composants s'articulent.
- [Agent Kubernetes](/docs/telemetry/kubernetes-agent): Le collecteur qui envoie la télémétrie d'un cluster.
- [Enterprise Edition](/docs/self-hosted/enterprise): Les remplacements de rétention et les autres fonctionnalités Enterprise.
:::
