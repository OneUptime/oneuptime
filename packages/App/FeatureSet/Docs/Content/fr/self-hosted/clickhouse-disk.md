# Disque ClickHouse

ClickHouse garde toute la télémétrie d'un serveur : ses journaux, métriques, traces, exceptions et profils. Quand l'un de ses disques se remplit, ClickHouse cesse d'enregistrer la télémétrie. OneUptime vérifie chaque disque ClickHouse toutes les cinq minutes, et prévient les administrateurs principaux avant qu'un disque ne soit plein.

:::cards
- [Ce qui vous est signalé](#ce-qui-vous-est-signalé): Un e-mail, puis une notification de panne.
- [Quand il se remplit](#quand-il-se-remplit): La prévision, et les 30 derniers jours de chaque disque.
- [Changer ou désactiver la notification](#changer-ou-désactiver-la-notification): Un interrupteur sur la page ClickHouse.
- [Donner plus de place à ClickHouse](#donner-plus-de-place-à-clickhouse): Un disque plus grand, ou moins de télémétrie.
- [Élagage automatique](#élagage-automatique): Supprimer la télémétrie la plus ancienne pour faire de la place.
- [Les définir depuis votre configuration](#les-définir-depuis-votre-configuration): Valeurs Helm ou `config.env`, pour un nouveau serveur.
- [Quand ClickHouse refuse la télémétrie](#quand-clickhouse-refuse-la-télémétrie): Tables en lecture seule, et Keeper.
- [Télémétrie au-delà de sa rétention](#télémétrie-au-delà-de-sa-rétention): Ce que ClickHouse aurait dû supprimer, et comment libérer la place.
:::

## Ce qui vous est signalé

C'est le disque le plus plein qui compte : sur un cluster, c'est le disque le plus plein de n'importe quel shard ou réplica. Un disque dont on prévoit qu'il sera plein d'ici 14 jours compte aussi, quel que soit son remplissage : voir [Quand il se remplit](#quand-il-se-remplit).

| Disque utilisé | Ce qui se passe |
| --- | --- |
| 80 %, le seuil de notification | **Santé OneUptime > Capacité** montre **Disque ClickHouse** comme proche de sa limite, avec le paramètre qui lui donne plus de place. Chaque administrateur principal reçoit un e-mail. |
| Plein prévu d'ici 14 jours | Comme au seuil. L'e-mail indique quand le disque sera plein. |
| Plein prévu d'ici 3 jours | Chaque administrateur principal reçoit le second e-mail, marqué critique. |
| 90 % | Chaque administrateur principal reçoit le second e-mail, marqué critique, et une notification de panne par push et SMS, par les canaux choisis sous **Santé OneUptime > Notifications de panne** dans le tableau de bord admin. |
| 5 points sous le seuil (75 %) | De nouveau sain. La prochaine fois que le disque se remplit, vous êtes de nouveau prévenu. |
| Sous 85 % après une notification de panne | Une notification de panne indique que le disque a de nouveau de la place. |

Chaque e-mail ne part qu'une fois. La notification de panne qui indique que le disque a de nouveau de la place part dans les 5 minutes, et toute autre au plus une fois par heure.

C'est activé pour chaque serveur, nouveau ou mis à niveau. Un serveur mis à niveau depuis une version où c'était désactivé l'active : voir [Mise à niveau](/docs/installation/upgrading#autres-changements-en-18).

## Quand il se remplit

OneUptime prévoit quand chaque disque ClickHouse sera plein à partir de ce que ClickHouse sait déjà : ce que prend sur le disque une journée de télémétrie, sur les sept derniers jours complets, et combien de temps une journée reste avant que sa rétention ne la supprime. Un disque qui se remplit encore jusqu'au volume que garde sa rétention n'est donc pas annoncé comme plein : une télémétrie conservée 15 jours cesse de faire grossir le disque dès que son premier jour est supprimé. La prévision ne couvre que la télémétrie. Ce qui grossit d'autre sur le disque, comme PostgreSQL, les images et les sauvegardes avec Docker Compose, compte dans son taux de remplissage, et donc dans les e-mails à 80 % et à 90 %.

- **Santé OneUptime > Capacité** et **Santé OneUptime > ClickHouse** montrent les 30 derniers jours de chaque disque, et indiquent quand il sera plein, comme « À 40 GB par jour, il sera plein dans environ 5 jours », ou à quel niveau sa télémétrie cesse de grossir, comme « La télémétrie cesse de grossir une fois sa rétention atteinte. Le disque contient alors environ 480 GB sur 500 GB, si rien d'autre n'y grossit ».
- **Santé OneUptime > Capacité**, sous **Plan de capacité**, indique si le disque a la place pour une fois et demie le niveau auquel ses données se stabilisent, et la taille qui le permet : avec le `helm upgrade` qui la définit sur Kubernetes, ou comme la taille à laquelle agrandir le disque du serveur sur Docker Compose.
- Un disque dont on prévoit qu'il sera plein d'ici 14 jours est proche de sa limite, quel que soit son remplissage : chaque administrateur principal reçoit l'e-mail, qui indique quand il sera plein, et Santé OneUptime montre un constat **Disque ClickHouse** avec la date. D'ici 3 jours, ils reçoivent le second e-mail, marqué critique, et le constat est un point à corriger. La notification de panne par push et SMS part toujours à 90 % utilisés.
- Un nouveau serveur indique qu'il n'y a pas encore assez d'historique : la prévision a besoin de trois jours de télémétrie sur le disque.
- Là où les parts de ClickHouse ne peuvent pas être lues, comme sur un nœud qui ne répond pas, la prévision lit plutôt les propres échantillons du disque : la médiane de ses variations d'un jour à l'autre sur les deux dernières semaines.
- Une table qui contient de la télémétrie que ClickHouse aurait dû supprimer est prévue comme la gardant toute, puisque sa rétention n'est pas appliquée : voir [Télémétrie au-delà de sa rétention](#télémétrie-au-delà-de-sa-rétention).

OneUptime garde un échantillon de chaque disque, et de chaque autre limite de la page Capacité, une fois par heure, pendant 400 jours. Les Workers suppriment les plus anciens.

Pour donner plus de place à un disque qui se remplit, sur Kubernetes augmentez `clickhouse.persistence.size` (`clickhouseOperator.altinity.persistence.size` avec l'opérateur Altinity) et exécutez `helm upgrade`. Sur Docker Compose, agrandissez le disque du serveur sur lequel il tourne. Ou gardez moins de télémétrie : voir [Donner plus de place à ClickHouse](#donner-plus-de-place-à-clickhouse).

## Changer ou désactiver la notification

:::steps
### Ouvrir la page ClickHouse
Dans l'Admin Dashboard, ouvrez **Santé OneUptime**, puis **ClickHouse**.

### Modifier la politique de capacité
Sélectionnez **Modifier la politique de capacité**. Désactivez **Avertir en cas de capacité élevée**, ou changez **Seuil de notification (%)**, puis enregistrez.
:::

- Désactivée, la notification n'envoie plus aucun e-mail ni aucune notification de panne au sujet du disque de ClickHouse. **Santé OneUptime > Capacité** montre toujours à quel point il est plein.
- Avec un seuil au-dessus de 90 %, le second e-mail et la notification de panne partent plutôt au seuil.

## Donner plus de place à ClickHouse

| Installation | Que faire |
| --- | --- |
| Kubernetes (Helm) | Augmentez `clickhouse.persistence.size`, ou `clickhouseOperator.altinity.persistence.size` avec l'opérateur Altinity, et exécutez `helm upgrade`. Le chart agrandit le volume sur place quand sa classe de stockage le permet. |
| Docker Compose | Agrandissez le disque du serveur sur lequel tourne Docker Compose. ClickHouse garde ses données dans le volume `clickhouse`, sur ce disque. |
| Toutes | Gardez moins de télémétrie : réduisez sa rétention sous **Paramètres du projet > Télémétrie & APM > Rétention des données**. Voir [Rétention des données](/docs/telemetry/data-retention). |

## Élagage automatique

L'élagage automatique est désactivé sauf si vous l'activez, sur la page ClickHouse.

Quand il est activé, OneUptime supprime définitivement les partitions de télémétrie les plus anciennes dans tout le cluster dès qu'un disque atteint le seuil de déclenchement de l'élagage (90 % sauf modification), jusqu'à ce que chaque disque soit revenu à la cible d'élagage (80 % sauf modification). La télémétrie supprimée ne peut pas être récupérée, sauf si vous avez une sauvegarde.

Chaque passage figure dans **Santé OneUptime > Journal de santé**, avec la part de télémétrie dans l'espace utilisé du disque le plus plein. Quand l'essentiel était autre chose, comme avec Docker Compose, où PostgreSQL, les images et les sauvegardes sont sur le même disque, l'élagage peut ne jamais atteindre sa cible : [mettez les données de OneUptime sur leur propre disque](/docs/installation/docker-compose#mettre-les-données-de-oneuptime-sur-leur-propre-disque), ou supprimez les images des versions précédentes avec `npm run cleanup`.

## Les définir depuis votre configuration

Un serveur installé depuis Helm ou Docker Compose peut démarrer avec ces paramètres déjà réglés. Définissez-les dans les valeurs `clickhouseCapacity` du chart Helm, ou dans `config.env` pour Docker Compose :

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Valeur Helm | `config.env` | Ce qu'il accepte |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` ou `false`. Activé sauf `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | Un pourcentage entier de 1 à 100. 80 si non défini |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` ou `false`. Désactivé sauf `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | Un pourcentage entier de 1 à 100. 90 si non défini |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | Un pourcentage entier de 1 à 100, inférieur au seuil de déclenchement. 80 si non défini |

- Ils ne sont lus qu'une fois, quand le serveur est nouveau. Ensuite, c'est la page ClickHouse qui détient les paramètres et montre ceux en vigueur.
- Une valeur changée plus tard dans la configuration n'est pas appliquée. Changez-la sur la page.
- Chaque valeur est vérifiée comme la page la vérifie. Celle qui serait refusée, comme une cible au-dessus du seuil de déclenchement, est laissée de côté, et le journal du serveur dit pourquoi. Les autres sont tout de même définies.
- Laissez une valeur vide pour garder la valeur par défaut de OneUptime.

## Quand ClickHouse refuse la télémétrie

Chaque table ClickHouse dans laquelle OneUptime garde de la télémétrie est répliquée, et ClickHouse Keeper la coordonne, sur un seul serveur aussi. Là, Keeper tourne dans ClickHouse et garde son journal sur le disque de ClickHouse : un disque plein peut donc arrêter Keeper. Une table dont la session Keeper est perdue passe en lecture seule, et ClickHouse refuse chaque insertion dans celle-ci tout en répondant encore. La vue d'ensemble de Santé OneUptime, et `npm run doctor`, le signalent :

| Constat | Ce qu'il signifie |
| --- | --- |
| **Insertions refusées par ClickHouse** | Au cours des 10 dernières minutes, ClickHouse a refusé de la télémétrie, et dit pourquoi : `NOT_ENOUGH_SPACE` (un disque plein), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` ou `NO_ZOOKEEPER` (Keeper), `AUTHENTICATION_FAILED` (il n'accepte plus le mot de passe ClickHouse de OneUptime). On y lit aussi si OneUptime conserve cette télémétrie, pour l'enregistrer dès que ClickHouse l'acceptera, ou si elle n'a pas été enregistrée. |
| **Tables ClickHouse en lecture seule** | Les tables que ClickHouse garde en lecture seule, par nom. |
| **ClickHouse Keeper** | ClickHouse ne peut pas joindre Keeper. |
| **Insertions distribuées ClickHouse** | La télémétrie que ClickHouse garde pour ses shards et n'a pas pu transmettre, avec la table. |

Exécutez les instructions ci-dessous dans `clickhouse-client`, et lisez le journal de ClickHouse pour l'erreur, sur votre installation :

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

Utilisez le nom de votre release à la place de `my-oneuptime`. Avec l'opérateur Altinity, `kubectl get pods` liste ses pods ClickHouse et Keeper.
:::

Pour remettre en service les tables en lecture seule :

:::steps
### Donner de la place à ClickHouse
Si un disque est plein, [donnez d'abord plus de place à ClickHouse](#donner-plus-de-place-à-clickhouse).

### Vérifier Keeper
Sur un seul serveur, Keeper est ClickHouse lui-même : lisez le journal de ClickHouse pour l'erreur de Keeper. Avec l'opérateur Altinity, vérifiez les pods `<release>-clickhouse-keeper`.

### Redémarrer les tables en lecture seule
Dans `clickhouse-client`, listez-les, puis redémarrez chacune d'elles :

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

Si ClickHouse indique que les métadonnées d'une table dans Keeper sont perdues, exécutez plutôt `SYSTEM RESTORE REPLICA` sur celle-ci.
:::

Pour la télémétrie gardée pour les shards, lisez pourquoi elle n'a pas pu être transmise :

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

Corrigez ce que nomme `last_exception`, comme un shard arrêté, une table en lecture seule ou un disque plein. ClickHouse envoie alors les fichiers de lui-même ; `SYSTEM FLUSH DISTRIBUTED` sur la table les envoie tout de suite.

## Télémétrie au-delà de sa rétention

ClickHouse supprime la télémétrie au-delà de sa rétention lors de ses fusions en arrière-plan : les lignes d'une journée d'une même rétention partent ensemble, au premier minuit après la fin de leur rétention. Les fusions ne peuvent pas s'exécuter sur un disque presque plein, et une mutation échouée peut les bloquer. La télémétrie reste alors, et le disque se remplit plus vite que ne le permettent les paramètres de rétention.

Santé OneUptime le signale quand ClickHouse garde encore de la télémétrie qu'il aurait dû supprimer il y a au moins deux jours, avec les tables, leurs partitions et la taille. **Santé OneUptime > ClickHouse** montre quelle part des disques de ClickHouse elle occupe, la copie de chaque réplica comptée, sous **Au-delà de la rétention**.

- Une partition ne compte que lorsqu'elle est entièrement au-delà de sa rétention, sur chaque nœud. Une journée qui contient encore de la télémétrie dans sa rétention, sur n'importe quel shard, ne compte pas.
- Elle est lue à partir des parts de ClickHouse, sur chaque nœud. Tant qu'un nœud ne répond pas, **Au-delà de la rétention** affiche un tiret : on ne peut pas le savoir.

Exécutez les instructions ci-dessous dans `clickhouse-client`, sur votre installation :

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

Utilisez le nom de votre release à la place de `my-oneuptime`. Avec l'opérateur Altinity, `kubectl get pods` liste ses pods ClickHouse et Keeper.
:::

Pour libérer cette place :

:::steps
### Laisser ClickHouse fusionner
Si un disque est presque plein, [donnez plus de place à ClickHouse](#donner-plus-de-place-à-clickhouse). Ensuite, dans `clickhouse-client`, cherchez une mutation qui a échoué, et corrigez-la ou tuez-la :

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### Appliquer la rétention
Faites appliquer par ClickHouse la rétention à chaque partition que nomme Santé OneUptime, de la plus ancienne à la plus récente. Santé OneUptime montre la commande pour la plus ancienne, avec votre base de données et votre cluster, par exemple :

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

Elle ne supprime que les lignes au-delà de leur rétention. Suivez-la dans `system.mutations` jusqu'à ce qu'elle soit terminée :

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### Ou supprimer la partition
Pour libérer la place tout de suite, supprimez plutôt la partition, sur chaque nœud. `max_partition_size_to_drop = 0` lève la protection de ClickHouse contre la suppression d'une partition de plus de 50 Go, pour cette seule instruction :

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## Étapes suivantes

:::cards
- [Dimensionnement](/docs/installation/sizing): Combien de disque il faut à ClickHouse.
- [Rétention des données](/docs/telemetry/data-retention): Combien de temps la télémétrie est conservée.
:::
