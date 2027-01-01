# Surveillance des métriques

Un moniteur de métriques interroge les métriques que vos applications et votre infrastructure envoient à OneUptime, les combine avec des formules quand vous avez besoin d'un ratio ou d'un total, et compare le résultat à vos critères sur une plage de temps glissante. Utilisez-le pour les taux de requêtes, les ratios d'erreurs, la profondeur des files, le CPU, la mémoire et le disque – n'importe quelle série numérique –, avec une alerte par hôte ou par conteneur quand vous le regroupez.

:::cards
- [Créer le moniteur](#créer-un-moniteur-de-métriques): Requêtes, formules, une plage de temps et des critères.
- [Comment il est évalué](#comment-il-est-évalué): Points de données, formules et agrégation des critères.
- [Exemple](#exemple-une-file-qui-grossit): Les mêmes données sous chaque agrégation.
- [Alertes par série](#alertes-par-série-group-by): Une alerte par hôte, conteneur ou point de montage.
:::

## Fonctionnement

```mermaid title="Des requêtes de métriques à un statut, chaque minute"
flowchart TB
    Src["Applications et hôtes"] -->|OpenTelemetry| Store[("Métriques dans OneUptime")]
    Store --> Query["Requêtes a, b<br/>un point de données par intervalle"]
    Query --> Formula["Formules, comme a / b * 100"]
    Formula --> Reduce["Agrégation du critère<br/>Moyenne, Maximum, Any Value"]
    Reduce --> Check{"Condition remplie ?"}
    Check -->|Oui| Act["Changer le statut,<br/>alerte ou incident"]
```

Chaque minute, OneUptime exécute chaque requête de métriques du moniteur sur sa plage de temps. Une requête renvoie un point de données par intervalle de temps, et les formules combinent les requêtes intervalle par intervalle. Chaque critère réduit ensuite les points de données de la requête ou de la formule qu'il vérifie – à leur moyenne, à leur maximum ou à un test de chaque point – et compare le résultat à son seuil.

## Avant de commencer

- Vos applications ou votre infrastructure envoient des métriques à OneUptime via OpenTelemetry. Voir [OpenTelemetry](/docs/telemetry/open-telemetry).
- Connaissez le nom de la métrique et les attributs sur lesquels vous voulez filtrer ou regrouper. Les listes **Métrique** et **Regrouper par** ne proposent que des noms et des attributs qu'OneUptime a reçus.

## Créer un moniteur de métriques

:::steps
### Commencer un nouveau moniteur

Allez dans **Moniteurs** et cliquez sur **Créer un moniteur**. Ou bien, dans l'explorateur de métriques, construisez le graphique que vous voulez surveiller et cliquez sur **Créer un moniteur à partir de cette vue** : le nouveau moniteur commence avec ses requêtes.

### Choisir Metrics

Sous **Type de moniteur**, cliquez sur **Plus de types de moniteurs** et choisissez **Métriques** sous **Télémétrie**, ou tapez `metrics` dans le champ de recherche. Saisissez un **Nom**, puis cliquez sur **Suivant**.

### Ajouter les requêtes de métriques

Dans **Métrique à surveiller**, choisissez une **Métrique** et la façon de l'**Agréger par**. Ouvrez **Filtres et regroupement** pour filtrer par attributs ou **Regrouper par** l'un d'eux. Cliquez sur **Ajouter une métrique** pour une autre requête, ou sur **Ajouter une formule** pour les combiner. Le graphique sous les requêtes montre les dernières heures, avec la valeur de la règle en ligne rouge, pour que vous voyiez les valeurs que la règle vérifiera.

### Dire quand alerter

Dans **Quand alerter**, choisissez dans **Mesuré comme** comment la métrique est mesurée, puis une **Fenêtre de temps**, une **Condition** et une **Valeur**. Quand l'étape a plus d'une requête ou formule, choisissez aussi la **Métrique** que lit la règle. La phrase en dessous redit la règle en termes simples.

### Choisir ce qui se passe

Dans **Ce qui se passe**, choisissez **Créer une alerte**, **Déclarer un incident** ou **Les deux**, puis donnez-lui un titre et une gravité. Tant que la règle correspond, le moniteur affiche le statut indiqué sous **Plus de champs** ; quand elle ne correspond plus, le moniteur revient à son statut par défaut et l'alerte ou l'incident se résout de lui-même.

### Créer le moniteur

Cliquez sur **Créer un moniteur**. Le moniteur s'ouvre sur sa page **Vue d'ensemble**, et sa première évaluation a lieu dans la minute. La carte en haut de la page trace ce que le moniteur vérifie, tel qu'il le lit, sur les trois dernières heures : la valeur de chaque critère est une ligne sur la requête ou la formule qu'il compare, le côté qui alerte est ombré, et les changements de statut du moniteur ainsi que les incidents et les alertes qu'il ouvre sont marqués sur la chronologie, pour que vous voyiez à quel point la métrique est proche d'alerter. Choisissez une autre plage de temps, faites glisser sur un graphique pour zoomer, ou changez et ajoutez des métriques sur place ; une valeur sur une somme ou un nombre est tracée sur les plages dont les points durent une minute, comme le moniteur les compte.
:::

## Ce qu'il interroge

### Requêtes de métriques

| Champ | Ce qu'il fait | Par défaut |
| --- | --- | --- |
| **Métrique** | La métrique à interroger. | Obligatoire |
| **Agréger par** | Comment les valeurs de chaque intervalle de temps sont combinées en un point de données : Moy., Somme, Min, Max, Comptage, ou un centile – P50, P75, P90, P95 ou P99. | Moy. |
| **Filtrer par attributs** (sous **Filtres et regroupement**) | Seulement les séries dont les attributs remplissent ces conditions. | Aucun filtre |
| **Regrouper par** (sous **Filtres et regroupement**) | Une série par valeur unique de ces attributs – voir [Alertes par série](#alertes-par-série-group-by). | Une seule série |

Chaque requête et chaque formule reçoit une variable – `a`, `b`, `c` et ainsi de suite – dans l'ordre où vous les ajoutez. Un critère nomme par cette variable la requête ou la formule qu'il compare, et n'est pas enregistré si le moniteur n'en a aucune de ce nom. Un moniteur enregistré avant que OneUptime ne le vérifie peut encore avoir un tel critère : il est évalué avec la première requête à la place, et la page du moniteur ainsi que le journal de ses vérifications le disent jusqu'à ce que vous en choisissiez une autre.

### Formules

Une formule combine des variables de requête avec `+`, `-`, `*`, `/`, `%`, `^` et des parenthèses, intervalle par intervalle. Vous pouvez écrire les variables avec ou sans `$` devant :

- `a / b * 100` – la part de `b` que représente `a`, en pourcentage
- `a + b` – deux métriques additionnées
- `a - b` – la différence entre elles

### Fenêtre de temps glissante

La **Fenêtre de temps** de **Quand alerter** fixe la profondeur à laquelle chaque évaluation remonte : **Dernière minute**, **Dernières 5 minutes**, **Dernières 10 minutes**, **Dernières 15 minutes**, **Dernières 30 minutes**, **Dernière heure**, **Dernières 2 heures**, **Dernières 3 heures**, **Dernières 6 heures**, **Dernières 12 heures**, **Dernières 24 heures**, **2 derniers jours**, **3 derniers jours**, **7 derniers jours**, **14 derniers jours**, **30 derniers jours**, **60 derniers jours**, **90 derniers jours**, **180 derniers jours** ou **365 derniers jours**.

Plus la fenêtre est longue, plus chaque intervalle de temps est large, si bien qu'un point de données représente plus de temps :

| Fenêtre de temps | Un point de données par |
| --- | --- |
| Dernière minute à Dernières 3 heures | minute |
| Dernières 6 heures, Dernières 12 heures | 5 minutes |
| Dernières 24 heures | 15 minutes |
| 2 derniers jours, 3 derniers jours | 30 minutes |
| 7 derniers jours | heure |
| 14 derniers jours, 30 derniers jours | jour |
| 60 derniers jours à 180 derniers jours | semaine |
| 365 derniers jours | mois |

## Comment il est évalué

- **Chaque minute.** Un moniteur de métriques n'est pas vérifié par des sondes ; il n'a donc pas d'intervalle à régler ni de page **Sondes et intervalle**.
- **Les requêtes, puis les formules.** Chaque requête renvoie un point de données par intervalle de temps de la plage, selon son **Agréger par**. Les formules sont calculées pour chaque intervalle à partir des points de données des requêtes. Une requête qui compte ce qui s'est passé, la somme ou le nombre d'un compteur ou d'un histogramme, compte 0 dans un intervalle où elle n'a aucun point de données, une fois l'intervalle terminé depuis une minute, si bien qu'une part d'échecs vaut 0 % là où rien n'a échoué. Une jauge, une moyenne ou un centile sans point de données est inconnu, et la formule laisse cet intervalle de côté.
- **Puis la mesure de la règle.** La règle réduit les points de données de sa métrique à ce qu'elle compare à sa valeur, comme l'indique **Mesuré comme** :

| Mesuré comme | Dans les critères personnalisés | La condition est vérifiée sur… |
| --- | --- | --- |
| La moyenne | Moyenne | la moyenne des points de données |
| La somme | Somme | la somme des points de données |
| La valeur la plus haute | Maximum Value | le point de données le plus élevé |
| La valeur la plus basse | Minimum Value | le point de données le plus bas |
| Chaque valeur (toute la fenêtre) | All Values | chaque point de données : tous doivent remplir la condition et couvrir toute la plage de temps |
| Une valeur quelconque (à tout moment) | Any Value | chaque point de données : il suffit que l'un d'eux remplisse la condition |

- **Les critères de haut en bas.** Sur un moniteur sans Group By, le premier critère qui correspond décide ; placez donc le plus grave en premier. Un moniteur regroupé vérifie chaque critère pour chaque série – voir [L'évaluation des critères diffère](#lévaluation-des-critères-diffère).
- **L'absence de données n'est pas zéro.** Quand la requête ne renvoie aucun point de données sur la plage de temps, la règle fait ce que dit **S'il n'y a pas de données**, sous **Plus de champs** dans **Quand alerter** : **Rien** (la valeur par défaut – la règle ne correspond pas), **Compter comme zéro** ou **Alerter, comme si elle correspondait**. La moyenne et les percentiles d'un histogramme n'ont aucun point de données tant que rien n'est mesuré : un service sans requêtes n'a pas de temps de réponse.
- **Une série qui s'arrête équivaut à une absence de données.** Quand le récepteur Prometheus d'un collecteur ne peut plus lire une série, parce que sa collecte a échoué ou que la série a disparu, il envoie un marqueur d'obsolescence : un point de données sans valeur. La série s'arrête là. Un marqueur n'est jamais une valeur de 0 : un intervalle qui ne contient que des marqueurs n'a aucun point de données, et un marqueur à côté de valeurs réelles n'en modifie aucune. Ainsi, une collecte qui échoue ne déclenche jamais une règle qui alerte en dessous d'un seuil, et une règle qui alerte sur le silence se déclenche dès que la plage de temps ne contient plus que des marqueurs.
- **Chaque valeur a besoin de toute la plage de temps.** Une série ne remplit une règle mesurée comme **Chaque valeur (toute la fenêtre)** qu'une fois que ses points de données couvrent la plage de temps, de son début à maintenant, sans trou de plus d'un point de données manquant. Les données qui continuent d'arriver en retard (celles de CloudWatch, ou celles d'un collecteur dont l'horloge retarde) comptent jusqu'où elles vont, et l'alerte ou l'incident indique avec quel retard elles arrivent. Un hôte, un conteneur ou un deployment qui vient de commencer à envoyer des données, ou qui est resté silencieux un moment, attend d'avoir des données sur toute une plage de temps, et le journal d'évaluation indique où il en est : `Waiting for 15 minutes of data: 2 of 15 minutes so far`. Une série dont l'alerte ou l'incident est déjà ouvert est jugée sur ses seuls points de données, si bien qu'un court trou dans ses données ne le résout pas. Si la métrique envoie des données moins souvent que la durée de la plage de temps, un point de données isolé compte pour toute la plage dès qu'il a quelques minutes ; pour juger combien de temps une valeur dure, la plage de temps doit couvrir au moins deux intervalles d'envoi.
- **L'indisponibilité d'OneUptime lui-même n'est pas un silence.** Tant que la plage de temps contient une période où OneUptime lui-même ne recevait pas de données – il redémarrait, était mis à jour ou rattrapait un retard –, la vérification attend : le statut ne change pas, et aucun incident ni aucune alerte n'est ouvert ni résolu, quoi que dise **S'il n'y a pas de données**. Voir [Quand OneUptime ne reçoit pas de données](/docs/monitor/when-oneuptime-is-not-receiving).
- **Une vérification a des limites.** Un moniteur peut avoir jusqu'à 50 requêtes et 50 formules, une requête jusqu'à 50 filtres sur des attributs, et un filtre peut chercher un texte de 2 000 caractères au plus. Les requêtes d'une vérification disposent ensemble de quatre minutes et demie, et ce qu'elles trouvent peut occuper jusqu'à 384 Mo de mémoire : en règle générale assez pour deux requêtes de 100 000 points de données chacune avec une formule des deux. Un moniteur qui dépasse l'une de ces limites n'est pas jugé : il n'ouvre et ne résout rien, et ses journaux indiquent de quelle limite il s'agit. Si cela dure une heure, les propriétaires du moniteur sont prévenus une fois. Filtrez alors les requêtes, regroupez par moins d'attributs ou répartissez-les sur plusieurs moniteurs. Sur un serveur auto-hébergé, `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` dans les [paramètres](/docs/self-hosted/settings-reference) accorde plus de mémoire à une vérification.

## Critères

Ces moniteurs évaluent toujours la **Valeur de la métrique** – la valeur agrégée de la requête de métriques ou de la formule configurée. **Quand alerter** configure un critère à partir de **Mesuré comme**, **Fenêtre de temps**, **Condition** et **Valeur**. Quand la métrique a une unité, choisissez l'unité de la valeur à côté. Sa **Condition** est **Au-dessus de**, **Supérieur ou égal à**, **En dessous de**, **Inférieur ou égal à**, **Exactement**, **Tout sauf**, **Anormalement haut**, **Anormalement bas**, **Anormalement haut ou bas**, **Devrait dépasser** ou **Devrait passer sous**. Pour plusieurs critères, comme des paliers de gravité, cliquez sur **Modifier en critères personnalisés** sous **Plus de champs** dans **Ce qui se passe** : chaque critère y a une **Métrique**, une **Agrégation**, une **Condition** et un **Seuil**.

| Condition | Correspond quand la valeur est… |
| --- | --- |
| **Supérieur à** | au-dessus du seuil |
| **Supérieur ou égal à** | égale ou supérieure au seuil |
| **Inférieur à** | en dessous du seuil |
| **Inférieur ou égal à** | égale ou inférieure au seuil |
| **Égal à** | exactement le seuil |
| **Différent de** | tout sauf le seuil |
| **Anormalement élevé** | au-dessus de la plage attendue pour cette heure de la semaine |
| **Anormalement bas** | en dessous de cette plage |
| **Anormal** | hors de cette plage, dans un sens ou dans l'autre |
| **Devrait dépasser** | se dirige au-dessus du seuil : sa tendance le dépasse d'ici la fin de **Horizon** |
| **Devrait passer sous** | se dirige sous le seuil, d'ici la fin de **Horizon** |
| **Aucune donnée** | absente, car la requête n'a rien envoyé dans la fenêtre |
| **Données reçues** | présente, car la requête a envoyé quelque chose dans la fenêtre |

Les conditions d'anomalie n'ont pas de seuil. **Quand alerter** affiche à la place **Sensibilité** – Faible, Moyen (la valeur par défaut) ou Élevé –, et les critères personnalisés aussi une **Fenêtre de référence** – 14 jours (la valeur par défaut), 28, 60 ou 90 –, et chaque point de données est comparé à la même heure de la semaine les jours précédents, aussi loin que remonte cette fenêtre. Ce qui se passe maintenant n'entre jamais dans cette comparaison : un changement qui dure continue donc d'alerter jusqu'à ce que, une semaine plus tard, il soit entré dans ces jours précédents. Tant que cette heure de la semaine n'a pas deux semaines d'historique, le critère est encore en apprentissage et ne produit aucune alerte.

Les conditions de prévision comparent la direction que prend la métrique avec le seuil : un disque qui se remplit un peu chaque jour déclenche une alerte des jours avant d'être plein. Chaque vérification trace une droite à travers les points de données de chaque série dans la **Fenêtre de temps** et la prolonge aussi loin que l'indique **Horizon**, de 1 heure à 30 jours : une semaine si vous ne le changez pas. Le critère correspond quand cette droite a franchi le seuil à la fin de ce délai, et son incident indique où va la métrique et quand elle franchit le seuil. Choisissez une fenêtre longue, comme **7 derniers jours**, pour que la droite suive la croissance de la métrique et non ses variations quotidiennes. Une série est prévue dès que ses données couvrent la moitié de la fenêtre, et ne l'est plus dès que ses données cessent d'arriver. Pour être averti avant qu'un système de fichiers se remplisse, surveillez `system.filesystem.utilization` avec Max, regroupé par hôte et point de montage, et alertez quand sa prévision dépasse 90 % d'ici 7 jours.

Ce à quoi un point de données est comparé dépend de la requête :

- **Ses services.** Un moniteur qui nomme des services est comparé à ces seuls services. Un moniteur qui n'en nomme aucun est comparé à tous les services qui remontent la métrique.
- **Une moyenne, un minimum, un maximum ou un centile d'une métrique simple** est comparé aux échantillons de la métrique, aussi loin que remonte la **Fenêtre de référence**.
- **Une somme ou un décompte, et toute requête sur un histogramme,** est comparé aux propres points de données de la requête, tout comme un centile de la métrique `_bucket` d'un histogramme Prometheus. Ces points sont conservés aussi longtemps que vos métriques, la comparaison ne remonte donc pas plus loin : 15 jours, sauf si vous l'avez modifié.
- **Une requête filtrée ou regroupée par un attribut** est comparée à ses propres points de données, chaque série aux siens, si bien qu'un hôte est jugé sur ce que fait cet hôte. Ils remontent aussi loin que vos métriques sont conservées. Si c'est moins de deux semaines, une moyenne, un minimum, un maximum ou un centile est plutôt comparé à toutes les séries de ses services, ce qui ne remarque qu'un changement assez grand pour sortir de la plage de toutes ces séries, et une somme, un décompte ou une requête sur un histogramme reste en apprentissage. Un centile d'un histogramme, sauf celui d'une métrique `_bucket` de Prometheus, reste toujours en apprentissage. Un moniteur divisé en plus de 5 000 séries est traité comme si vos métriques étaient conservées moins de deux semaines.

Une somme ou un décompte n'est considéré comme bas que sur un point de données complet suivi d'un autre point complet, car les plus récents sont encore en train de se remplir. Une fenêtre d'une minute ne peut donc trouver qu'une valeur haute.

Un moniteur de métriques créé dans « Créer un moniteur » commence avec une règle sur sa première requête : **La moyenne** sur **Dernières 5 minutes**, **Au-dessus de** la **Valeur** saisie, et **Créer une alerte**.

Un nouveau moniteur de métriques créé via l'API ou Terraform n'a que les critères que vous lui donnez. Sans critère, il n'est jamais évalué et garde le statut avec lequel il a commencé. Ces deux-ci sur sa première requête sont un point de départ, tous deux avec l'agrégation **Au moins une valeur** :

| Critère | Condition | Effet |
| --- | --- | --- |
| Vérifier si … est hors ligne | **Égal à** `0` | Passe le moniteur hors ligne et déclare un incident, résolu automatiquement |
| Vérifier si … est en ligne | **Supérieur à** `0` | Passe le moniteur en ligne |

> [!NOTE]
> Le critère hors ligne se déclenche sur une valeur rapportée de 0, pas sur le silence. Pour alerter quand une métrique cesse d'arriver, réglez son **En l'absence de données** sur **Déclencheur**.

## Exemple : une file qui grossit

Vous voulez un incident quand la file de checkout reste profonde. La requête `a` est la jauge `checkout.queue.depth`, avec **Agréger par** Max, et la **Fenêtre de temps** est **Dernières 5 minutes**. Une évaluation voit ces cinq points de données d'une minute :

| Minute | 10:01 | 10:02 | 10:03 | 10:04 | 10:05 |
| --- | --- | --- | --- | --- | --- |
| `a` | 640 | 980 | 1 500 | 1 620 | 1 100 |

Une règle **Au-dessus de** `1000` donne une réponse différente pour chaque choix de **Mesuré comme** :

| Mesuré comme | Comparé à 1 000 | Correspond ? |
| --- | --- | --- |
| La moyenne | 1 168 | Oui |
| La somme | 5 840 | Oui |
| La valeur la plus haute | 1 620 | Oui |
| La valeur la plus basse | 640 | Non |
| Chaque valeur (toute la fenêtre) | 640, 980, 1 500, 1 620, 1 100 | Non – deux points ne dépassent pas 1 000 |
| Une valeur quelconque (à tout moment) | 640, 980, 1 500, 1 620, 1 100 | Oui – 1 500 le dépasse |

**La moyenne** alerte sur un engorgement qui dure et ignore une minute isolée ; **Chaque valeur (toute la fenêtre)** attend que chaque minute de la plage soit profonde ; **Une valeur quelconque (à tout moment)** alerte dès la première minute profonde.

## Alertes par série (Group By)

**Regrouper par** sur une requête de métriques divise cette requête en une série par valeur unique d'attribut – une par hôte, une par conteneur, une par point de montage –, et un moniteur avec Group By évalue chaque série indépendamment. Ce seul réglage fait la différence entre « la flotte n'est pas en bonne santé » et « `prod-db-01` n'est pas en bonne santé ».

### Une alerte par groupe

Avec Group By sur `host.name`, un moniteur d'utilisation du disque qui surveille cinquante hôtes lève **une alerte (ou un incident) par hôte en dépassement**. L'hôte A qui se remplit ouvre sa propre alerte ; l'hôte B qui se remplit dix minutes plus tard ouvre une seconde alerte, distincte, à côté.

Sans Group By, le même moniteur est un scalaire unique : la requête réduit tous les hôtes à un seul nombre et le moniteur lève **une seule alerte pour tout le moniteur**. Tant que cette alerte est ouverte, un second hôte en dépassement ne produit rien – le moniteur alerte déjà, il n'y a donc rien de nouveau à lever, et l'ingénieur d'astreinte n'apprend jamais l'existence de l'hôte B. **Définir Group By, c'est ainsi qu'on obtient des alertes par hôte.** Si vous voulez être alerté par hôte, par conteneur ou par point de montage, définissez-le.

### Résolution indépendante

Chaque alerte par groupe suit son propre groupe. Quand l'hôte A repasse sous le seuil, son alerte se résout de son côté, et l'alerte de l'hôte B reste ouverte jusqu'à ce que l'hôte B se rétablisse. Le rétablissement d'un groupe ne ferme jamais l'alerte d'un autre.

Un groupe qui n'envoie rien ne s'est pas rétabli. Quand ses libellés nomment un hôte, un cluster, une base de données ou une autre ressource que OneUptime répertorie, et que l'on n'a aucune nouvelle de cette ressource alors que d'autres envoient des données, son alerte reste ouverte et le moniteur garde le statut qu'il tient d'elle. L'évaluation dans les journaux du moniteur nomme la ressource et dit depuis quand elle est silencieuse. L'alerte se résout dès que la ressource envoie de nouveau des données et va bien, qu'elle est archivée ou qu'elle est restée silencieuse pendant 24 heures. Un groupe qui prend fin alors que sa ressource envoie toujours des données, comme un pod supprimé ou un disque démonté, se résout de lui-même. Avec **En l'absence de données** sur **Treat As Zero**, un groupe silencieux compte pour 0 : son alerte se résout, sauf si 0 satisfait aussi le critère.

Un moniteur groupé par hôte, cluster ou autre ressource répertoriée remarque aussi celle qui n'envoie plus rien, quand son critère dit ce que signifient des données manquantes. Il attend des données de 10 000 ressources au plus, les premières par nom. S'il y en a davantage, une des autres peut devenir silencieuse sans alerte, et l'évaluation le dit.

### Beaucoup de groupes à la fois

Une vérification ouvre l'alerte d'un critère pour 50 groupes au plus, et son incident pour 50 au plus. Quand davantage de groupes passent en dépassement en même temps, par exemple quand un nœud tombe avec tous ses pods, les 50 premiers reçoivent la leur, et une alerte (ou un incident) de plus s'ouvre pour les autres : son titre indique pour combien de groupes elle vaut, et sa description les nomme. Tant qu'elle est ouverte, ces groupes n'ouvrent rien pour eux-mêmes, et elle se résout dès qu'aucun d'eux n'est plus en dépassement. Un groupe qui passe en dépassement plus tard reçoit la sienne, comme tout groupe.

### Chaque série dans la vue d'ensemble

La **Vue d'ensemble** du moniteur liste dans **Séries** chaque série que sa dernière vérification a lue : les libellés de la série, tels que ses alertes les nomment, sa dernière valeur, les critères qu'elle satisfait et son incident ou son alerte ouverts. Une série qui conserve le statut du moniteur affiche **Conserve le statut**. Un moniteur qui a beaucoup de séries en liste 50, d'abord celles qui conservent le statut ou satisfont un critère, et indique combien il y en a.

### Ce que garde chaque alerte

Chaque alerte ou incident ouvert pour un groupe ne garde la vérification qui l'a ouvert que pour ce groupe : sa série, ses points et le résumé de l'évaluation. Aucune vérification conservée ne dépasse 256 KB, et les journaux de celle qui a dû être réduite pour tenir l'indiquent.

Les alertes et les incidents ouverts auparavant gardaient tous les groupes de l'évaluation, jusqu'à des dizaines de mégaoctets chacun, sur l'enregistrement et de nouveau sur chacun de ses changements d'état. Après la mise à jour, une tâche qui s'exécute toutes les heures les réduit petit à petit, en gardant le groupe propre à chaque enregistrement, jusqu'à ce qu'il n'en reste plus.

> [!NOTE]
> Sur une installation auto-hébergée, PostgreSQL réutilise l'espace laissé par les vérifications réduites, mais ne le rend pas au disque. Pour réduire la base de données une fois qu'elles sont réduites, exécutez `VACUUM FULL` sur les plus grosses tables pendant une fenêtre de maintenance, car il verrouille chaque table pendant qu'il la réécrit, ou utilisez `pg_repack`, qui ne le fait pas.

### L'évaluation des critères diffère

- **Les moniteurs regroupés évaluent chaque critère.** Des niveaux de gravité peuvent donc se déclencher sur différents groupes en même temps : avec « Critical – supérieur à 95 » au-dessus de « Warning – supérieur à 80 », un hôte à 96 % ouvre une alerte critique tandis qu'un hôte à 85 % ouvre un avertissement, lors de la même vérification. Un hôte qui dépasse les deux niveaux ne reçoit toujours qu'une alerte – celle du premier critère qui correspond ; **ordonnez donc les critères du plus grave au moins grave**. Ces niveaux sont des critères sur la même métrique qui ne diffèrent que par leurs seuils. Des critères sur des métriques différentes ouvrent chacun leur propre alerte : un hôte qui dépasse son seuil de CPU et son seuil de mémoire lors d'une même vérification reçoit deux alertes.
- **Les moniteurs non regroupés s'arrêtent au premier critère qui correspond.** Seul ce critère se déclenche, ce qui est une raison de plus de placer le critère d'alerte au-dessus du critère sain : un critère sain large placé en premier correspond à presque chaque vérification et empêche le critère d'alerte en dessous d'être jamais évalué.
- **Le statut d'un moniteur regroupé revient avec les séries qui l'ont changé.** Le moniteur a un seul statut, fixé par le premier critère qui correspond parmi ceux qui changent le statut : un avertissement qui ne fait qu'alerter n'en fixe aucun. Un critère qui le ramène seulement à son **État du moniteur par défaut**, sans ouvrir d'alerte ni d'incident, attend les séries qui ont satisfait un critère fixant un autre statut, et correspond une fois que chacune d'elles le satisfait : un hôte qui n'a jamais été près du seuil ne ramène pas le moniteur. D'ici là, le moniteur conserve son statut, même quand aucun critère qui change le statut ne correspond ; un critère sain un peu en dessous du seuil empêche donc une série qui oscille autour de lui de faire basculer le statut. L'alerte de chaque série se résout toujours de son côté.

| Hôte | Disque utilisé | Critical (> 95) | Warning (> 80) | Alerte levée |
| --- | --- | --- | --- | --- |
| `prod-db-01` | 96 % | Oui | Oui | Critical |
| `prod-db-02` | 85 % | Non | Oui | Warning |
| `prod-db-03` | 40 % | Non | Non | Aucune |

### Choisir un attribut de regroupement

Regroupez par un attribut qui identifie vraiment une chose distincte pour laquelle vous alerteriez quelqu'un : l'attribut d'hôte pour une métrique d'hôte à l'échelle de la flotte, l'attribut de conteneur ou de pod pour une métrique de conteneur, l'attribut de point de montage ou de périphérique pour une métrique de système de fichiers ou d'E/S disque, l'attribut d'interface pour une métrique réseau. La liste **Regrouper par** est remplie à partir des attributs que votre collecteur envoie réellement ; choisissez donc dans la liste plutôt que de taper une clé à la main.

Ne regroupez pas une métrique qui est déjà un scalaire unique pour tout le système – un indicateur de leader à l'échelle du cluster, un arriéré d'ordonnanceur, ou le CPU d'un seul hôte sur un moniteur mono-hôte. Les regrouper produit exactement une série et ne change rien, à part les titres des alertes.

Les valeurs de l'attribut de regroupement sont aussi disponibles comme [variables de modèle](/docs/monitor/incident-alert-templating) dans le titre, la description et les notes de remédiation de l'alerte ou de l'incident – regrouper par `host.name` permet au titre de dire `Disk almost full on {{host.name}}`.

## Alerter sur une expression PromQL

Une étape peut surveiller une expression PromQL au lieu de requêtes de métriques : le langage de requête de Prometheus, sur les métriques de votre projet, comme sur la page [PromQL](/docs/telemetry/promql). Chaque série que renvoie l'expression est jugée à part, comme celles d'une requête groupée : elle ouvre sa propre alerte ou son propre incident, qui se résout quand cette série se rétablit ou n'est plus renvoyée.

:::steps
### Passer à PromQL

Dans **Métrique à surveiller**, cliquez sur **PromQL**. **Générateur de requêtes** revient aux requêtes de métriques.

### Écrire l'expression

Saisissez-la, par exemple `sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))`, ou partez de **Ajouter un nom de métrique**. Le graphique en dessous trace chaque série sur la fenêtre de temps et indique ce qui ne va pas dans une expression qui ne s'exécute pas, et [pourquoi une expression ne trouve rien](/docs/telemetry/promql#quand-une-requête-ne-trouve-rien).

### Définir la règle

Dans **Quand alerter**, choisissez dans **Mesuré comme** comment chaque série est mesurée, puis une **Fenêtre de temps**, une **Condition** et une **Valeur**, comme pour les requêtes de métriques. L'expression est évaluée à chaque minute de la fenêtre, donc **Chaque valeur (toute la fenêtre)** sur **Dernières 5 minutes** demande à une série de dépasser pendant cinq minutes, comme `for: 5m` dans une règle d'alerte Prometheus. Une fenêtre de plus d'une heure est évaluée à la place 30 à 60 fois, à intervalles égaux, celle d'un jour toutes les 24 minutes : ce qui se passe entre deux évaluations n'est pas vu.
:::

- **Une comparaison dans l'expression** ne garde que les séries pour lesquelles elle est vraie : `rate(errors_total[5m]) > 0.1` renvoie les séries au-dessus de 0.1, et aucune autre. Cliquez sur **Déplacer vers Quand alerter** pour en faire la comparaison de la règle : le graphique montre alors chaque série, et la règle les juge une à une. Tant que la comparaison reste dans l'expression, **Chaque valeur (toute la fenêtre)** demande qu'elle soit vraie à chaque minute évaluée. Une minute où elle ne l'est pas, alors que les données sont là, fait repartir l'attente de zéro et résout l'alerte, comme dans Prometheus, et le journal du moniteur nomme cette minute. Une minute sans données ne fait ni l'un ni l'autre.
- **Chaque série est jugée à chaque vérification.** Une vérification conserve jusqu'à 60 000 points de données, par exemple ceux de 1 000 séries sur une heure ou de 12 000 sur 5 minutes. Quand l'expression en renvoie davantage, elle conserve d'abord les séries dont une alerte ou un incident est ouvert, puis celles qui satisfont un critère. C'est seulement quand celles-ci sont déjà trop nombreuses que certaines sont laissées de côté : à cette vérification, rien ne s'ouvre ni ne se résout pour elles, et le journal du moniteur indique combien elles sont. Agrégez alors l'expression avec `sum by (...)`, ajoutez des sélecteurs de labels ou raccourcissez la fenêtre de temps.
- **Les limites de toute requête PromQL s'appliquent**, sur les métriques des services que nomme le moniteur, ou de tout le projet s'il n'en nomme aucun.
- **Ses graphiques tracent l'expression.** La carte en haut de la page **Vue d'ensemble** du moniteur trace chaque série que renvoie l'expression, et un incident ou une alerte qu'il ouvre trace la seule série qui l'a déclenché, avec la valeur du critère en ligne et le côté qui alerte ombré. Ils la lisent comme vous pouvez la lire, avec les mêmes limites que la page [PromQL](/docs/telemetry/promql).
- **Ses changements de statut renvoient vers les journaux et les traces de la série.** **Voir la cause** dans la **Chronologie de statut** du moniteur, et la notification du changement, se terminent par des liens vers les journaux et les traces de la série qui a fixé le statut. Ces liens filtrent par les attributs dont sont issus les labels de la série, tels que les journaux et les spans les conservent : `resource_host_name` est `resource.host.name`, et `job` est le nom de son service. Un label qui ne vient pas d'un seul attribut est laissé de côté : celui que l'expression a créé, comme le fait `label_replace`, celui que seules les métriques portent, comme `le` et `quantile`, et celui que deux attributs aux noms différents ont produit. Chaque lien indique par quoi il filtre et ce qu'il laisse de côté.
- **Les conditions d'anomalie ne sont pas proposées** : une expression n'a pas d'historique propre auquel se comparer. Les conditions de prévision, si.

## Dépannage

:::details Le graphique montre un dépassement, mais le moniteur n'a pas alerté
Vérifiez d'abord **Mesuré comme** : **Chaque valeur (toute la fenêtre)** ne correspond que quand chaque point de données de la plage dépasse, et **La moyenne** lisse un pic bref. **Chaque valeur (toute la fenêtre)** attend aussi qu'une série ait des données sur toute la plage de temps : un hôte ou un deployment qui vient de commencer à envoyer des données n'est donc pas encore jugé. Vérifiez ensuite que la règle lit bien la requête ou la formule voulue (`a` n'est pas la formule `c`), et que la **Valeur** est dans l'unité que vous pensez.
:::

:::details La métrique a cessé d'arriver et rien ne s'est passé
Une plage sans aucun point de données n'est pas une valeur de 0. Avec **S'il n'y a pas de données** à sa valeur par défaut, **Rien**, la règle ne correspond pas. Réglez-le sur **Alerter, comme si elle correspondait** sous **Plus de champs** dans **Quand alerter** pour alerter sur le silence.
:::

:::details Je reçois une seule alerte pour toute la flotte
La requête n'a pas de **Regrouper par** : tous les hôtes sont réduits à un seul nombre. Regroupez la requête par l'attribut d'hôte, de conteneur ou de point de montage – voir [Alertes par série](#alertes-par-série-group-by).
:::

:::details Un critère d'anomalie ne se déclenche jamais
Il est encore en apprentissage : l'heure de la semaine à laquelle il se compare n'a pas encore deux semaines d'historique. Une requête filtrée ou regroupée par un attribut apprend de sa propre série, donc un nouvel hôte ou pod doit apprendre, quelle que soit la durée depuis laquelle la métrique est envoyée. Un centile d'un histogramme, sauf celui d'une métrique `_bucket` de Prometheus, reste en apprentissage pour de bon, tout comme une somme, un décompte ou une requête sur un histogramme filtrés ou regroupés par un attribut si vos métriques sont conservées moins de deux semaines : il n'existe aucun historique auquel les comparer.
:::

## Étapes suivantes

:::cards
- [Modèles d'incident et d'alerte](/docs/monitor/incident-alert-templating): Mettre l'hôte et la valeur dans les titres d'alerte.
- [Surveillance des journaux](/docs/monitor/logs-monitor): Alerter sur le volume et le contenu des journaux, par groupe.
- [Surveillance des hôtes](/docs/monitor/host-monitor): Des vérifications prêtes à l'emploi de CPU, de mémoire et de disque pour vos hôtes.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Envoyer des métriques à OneUptime.
:::
