# Épisodes d'alertes et règles de regroupement

Quand une base de données tombe, vingt moniteurs peuvent lever vingt alertes en quelques minutes. Un épisode les réunit en un seul enregistrement que votre équipe prend en compte et résout d'un coup, et une règle de regroupement décide quelles alertes en font partie. Cette page montre comment fonctionne le regroupement, comment configurer une règle et comment un épisode se comporte une fois ouvert.

:::cards
- [Comment fonctionne le regroupement](#comment-fonctionne-le-regroupement): Règles, clés de regroupement et fenêtres de temps.
- [Créer une règle de regroupement](#créer-une-règle-de-regroupement): À partir d'un modèle en un clic, ou la vôtre.
- [Comment se comporte un épisode](#comment-se-comporte-un-épisode): Sa gravité, ses états et quand il se résout.
- [Qui un épisode alerte](#qui-un-épisode-alerte): Les politiques d'astreinte de la règle et celles des alertes elles-mêmes.
:::

## Comment fonctionne le regroupement

Le regroupement s'exécute une fois pour chaque nouvelle alerte, juste après l'exécution de ses politiques d'astreinte. L'alerte est comparée à vos règles de regroupement activées, de haut en bas de la liste, et la première règle qui lui correspond décide de son épisode. Une alerte à laquelle aucune règle ne correspond reste seule.

```mermaid title="Où va une nouvelle alerte"
flowchart TB
    alert["Nouvelle alerte"] --> rule["La première règle<br/>qui lui correspond"]
    rule --> open(["Un épisode ouvert<br/>a sa clé ?"])
    open -->|Oui| join["Le rejoint"]
    open -->|Non| reopen(["Un résolu dans la<br/>fenêtre de réouverture ?"])
    reopen -->|Oui| reopened["Le rouvre"]
    reopen -->|Non| enough(["Assez d'alertes en cours<br/>qui correspondent ?"])
    enough -->|Oui| created["Ouvre un nouvel épisode<br/>avec toutes ces alertes"]
    enough -->|Pas encore| waits["Attend seule"]
```

- **Les conditions de la règle** décident à quelles alertes elle s'applique. Une règle sans condition s'applique à chaque nouvelle alerte.
- **La clé de regroupement** décide quelles alertes partagent un épisode : celles qui ont le même moniteur, la même ressource affectée, la même gravité, le même titre, celles des services qui s'appellent entre eux sur la carte des services, ou toute combinaison selon laquelle la règle regroupe. Une règle qui ne regroupe selon rien met dans un seul épisode chaque alerte qui lui correspond.
- **La fenêtre de temps** décide combien de temps un épisode continue d'accepter des alertes. Activée, une alerte ne le rejoint que si elle arrive dans la fenêtre suivant la dernière alerte de l'épisode. Désactivée, les alertes correspondantes continuent de le rejoindre jusqu'à ce que l'épisode soit résolu.
- **Attendre d'autres alertes** décide quand un nouvel épisode s'ouvre. Désactivé, comme dans une nouvelle règle, la première alerte correspondante en ouvre un. Activé, une alerte attend seule jusqu'à ce que son groupe compte en cours le nombre d'alertes correspondantes que vous avez fixé, puis un seul épisode s'ouvre avec toutes ces alertes. Voir [Ouvrir un épisode seulement pour plusieurs alertes](#ouvrir-un-épisode-seulement-pour-plusieurs-alertes).

Le regroupement a lieu à la création d'une alerte. Une règle que vous ajoutez aujourd'hui regroupe les alertes créées après elle ; elle ne regroupe pas à nouveau celles qui existent déjà.

> [!NOTE]
> Une alerte créée déjà prise en compte peut rejoindre un épisode ouvert mais n'en ouvre jamais, et une alerte créée résolue n'est pas regroupée du tout. Voir [Créée déjà prise en compte ou résolue](/docs/alerts/index#créée-déjà-prise-en-compte-ou-résolue).

## Créer une règle de regroupement

Allez dans **Alertes → Règles → Règles de regroupement**. La section **Règles** du menu latéral commence repliée, dépliez-la donc d'abord.

### Partir d'un modèle

Un projet sans règle de regroupement voit sept règles toutes prêtes au lieu d'une liste vide ; une fois que vous avez des règles, **Créer à partir d'un modèle** sur la carte les ouvre. **Ajouter une règle** en enregistre une en un clic, activée, en fin de liste et appliquée à chaque nouvelle alerte. Modifiez-la ensuite comme n'importe quelle autre règle.

| Modèle                                              | Regroupe                                                                  | Fenêtre de temps |
| --------------------------------------------------- | ------------------------------------------------------------------------- | ---------------- |
| **Regrouper les alertes d'un même moniteur**        | Un épisode par moniteur                                                   | 30 minutes       |
| **Regrouper les alertes sur la même ressource affectée** | Un épisode par ressource affectée, même d'un moniteur à l'autre | 30 minutes       |
| **Regrouper les alertes simultanées**               | Un épisode commun, quel que soit le moniteur                              | 10 minutes       |
| **Regrouper les alertes des services connectés** | Un épisode pour les services qui s'appellent entre eux sur la carte des services | 30 minutes       |
| **Regrouper les alertes par gravité**               | Un épisode par gravité                                                    | 30 minutes       |
| **Regrouper les répétitions d'une même alerte**     | Un épisode par titre d'alerte, sans tenir compte des chiffres ni de la casse | 1 heure       |
| **Consolider les alertes instables** | Un épisode par moniteur avec détection de battement, refroidissement et suppression des notifications par alerte | 30 minutes |

### Créer la vôtre

:::steps
#### Répondre à la question du regroupement

Cliquez sur **Créer une règle personnalisée** sous les modèles, ou sur **Créer une règle de regroupement d'alertes** sur la carte une fois que vous avez des règles. À l'étape **Regroupement**, **Regrouper les alertes par** pose une seule question : **Moniteur**, **Ressource affectée**, **Tout ensemble**, **Services connectés**, **Gravité**, **Titre** ou **Personnalisé**. Le **Nom** suit votre réponse jusqu'à ce que vous saisissiez le vôtre.

#### Régler la fenêtre de temps

**Ne regrouper que les alertes qui arrivent rapprochées** est activé, avec une fenêtre de 30 minutes. Modifiez les minutes, ou désactivez-le pour garder un épisode ouvert jusqu'à sa résolution.

#### Combiner des champs, pour Personnalisé

**Personnalisé** ajoute une étape **Regrouper par** avec huit interrupteurs : **Regrouper par moniteur**, **Regrouper par gravité d'alerte**, **Regrouper par titre d'alerte**, **Regrouper par étiquettes d'alerte**, **Regrouper par étiquettes de moniteur**, **Regrouper par services connectés**, **Regrouper par ressource affectée** et **Regrouper par série d'alertes**. Les étiquettes regroupent selon leur ensemble exact.

#### Restreindre

Sous **Quelles alertes**, **Toutes les alertes**, où démarre une nouvelle règle, regroupe chaque nouvelle alerte. Pour la restreindre, choisissez **Uniquement les alertes qui correspondent aux conditions** et ajoutez des conditions sur les moniteurs, les gravités, les étiquettes, les titres et les descriptions. Cliquez ensuite sur **Créer une règle de regroupement d'alertes**.
:::

Tout ce qu'une règle peut faire d'autre est replié sous **Plus de champs**, à la fin de l'étape **Regroupement**, en trois groupes. Replié, son en-tête nomme ce qu'il contient et indique la valeur de chaque paramètre que la règle utilise, si bien que modifier une règle ne masque jamais ce qu'elle fait.

| Groupe                          | Paramètres                                                                                                 |
| ------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| **Astreinte et propriété**      | Les **Politiques d'astreinte** à exécuter quand la règle ouvre un épisode, et les **Propriétaires de l'épisode**, **Notifier sur l'épisode plutôt que chaque alerte**. |
| **Cycle de vie de l'épisode**   | **Attendre d'autres alertes**, un interrupteur avec un nombre, puis **Rouvrir les épisodes résolus récemment**, **Attendre avant de résoudre un épisode** et **Résoudre les épisodes inactifs**, **Détecter et amortir le battement**, chacun un interrupteur avec ses minutes. |
| **Détails**                     | La **Description** de la règle, le **Modèle de titre de l'épisode**, le **Modèle de description de l'épisode** et les **Étiquettes de l'épisode**. |

Les règles sont vérifiées de haut en bas de la liste, et la première correspondance l'emporte : faites glisser une règle pour changer sa place. Placez les règles précises au-dessus des règles larges. La colonne **Regroupement** de la liste dit en une phrase ce que fait chaque règle, par exemple « Un épisode par moniteur ».

### Ouvrir un épisode seulement pour plusieurs alertes

**Attendre d'autres alertes**, sous **Cycle de vie de l'épisode**, garde une alerte isolée hors de tout épisode. Activez-le et indiquez combien : **Ouvrir un épisode dès que 3 alertes correspondantes sont en cours**, de 2 à 100.

- **Jusque-là, chaque alerte attend seule.** Une alerte qui ne trouve ni épisode ouvert de son groupe à rejoindre, ni épisode résolu à rouvrir, n'ouvre rien et n'exécute que ses propres politiques d'astreinte, comme une alerte à laquelle aucune règle ne correspond.
- **Puis un seul épisode s'ouvre avec toutes ces alertes.** L'alerte qui atteint le nombre ouvre l'épisode avec chaque alerte qui attendait. L'épisode prend le titre, le moniteur et la gravité de la première d'entre elles, sa gravité monte jusqu'à la plus grave, et les alertes suivantes le rejoignent comme d'habitude.
- **Seules les alertes en cours comptent.** Une alerte résolue entre-temps est terminée, si bien qu'un moniteur qui ne cesse de tomber et de se rétablir n'ouvre jamais d'épisode à lui seul. Tant que **Ne regrouper que les alertes qui arrivent rapprochées** est activé, les alertes doivent aussi être arrivées dans sa fenêtre les unes par rapport aux autres.
- **Le compte se fait par groupe.** Avec **Tout ensemble**, toutes les alertes correspondantes comptent, si bien qu'un épisode ne s'ouvre que pour une panne qui déclenche plusieurs moniteurs à la fois. Avec **Moniteur**, l'épisode d'un moniteur s'ouvre dès que ce moniteur a plusieurs alertes en cours.

La colonne **Regroupement** de la liste dit « Ouvre un épisode dès que 3 alertes correspondantes sont en cours ». Dans l'API et dans Terraform, ce sont `enableMinimumAlertCount` et `minimumAlertCount`.

### Regrouper les alertes des services connectés

Quand un service tombe en panne, les services qui l'appellent commencent eux aussi à échouer, et chacun déclenche une alerte sur son propre moniteur. **Services connectés** réunit ces alertes dans un seul épisode, à l'aide de la [carte des services](/docs/telemetry/topology) que OneUptime dessine à partir de vos traces.

- Les services d'une alerte sont ceux qui lui sont liés sous **Ressources affectées**, et ceux qui sont liés à son moniteur.
- Une alerte rejoint un épisode ouvert de la règle quand l'un de ses services est, appelle ou est appelé par un service d'une alerte qui s'y trouve déjà ; une défaillance qui se propage garde ainsi un seul épisode.
- Connecté veut dire à un appel de distance : deux services qui appellent seulement la même base de données ou la même API externe ne sont pas connectés, sinon une dépendance appelée par la moitié de vos services mettrait chaque alerte dans un seul épisode.
- Une alerte sans service est regroupée par son moniteur, comme le fait **Moniteur**.

Un appel qui n'a pas été vu depuis 30 jours disparaît de la carte des services, et la connexion avec lui. La colonne **Regroupement** de la liste dit « Les alertes des services connectés partagent un même épisode ». Dans l'API et dans Terraform, c'est `groupByConnectedServices`.

## Titres des épisodes

Sans modèle, un épisode porte le nom du moniteur de sa première alerte, ou les 50 premiers caractères du titre de l'alerte quand elle n'a pas de moniteur. Avec un **Modèle de titre de l'épisode** ou un **Modèle de description de l'épisode**, ces variables sont remplies. Tapez `{{` dans l'un ou l'autre champ pour en choisir une.

| Variable               | Remplie avec                                                                                    |
| ---------------------- | ----------------------------------------------------------------------------------------------- |
| `{{alertTitle}}`       | Le titre de la première alerte.                                                                 |
| `{{alertDescription}}` | La description de la première alerte.                                                           |
| `{{alertSeverity}}`    | La gravité de la première alerte.                                                               |
| `{{monitorName}}`      | Le nom du moniteur de la première alerte.                                                       |
| `{{alertCount}}`       | Le nombre d'alertes que contient l'épisode, réécrit à mesure que des alertes le rejoignent ou le quittent. |

Une variable pour laquelle la première alerte n'a pas de valeur, ou qui ne figure pas dans cette liste, est omise. Quand la première alerte est privée, `{{alertTitle}}` et `{{alertDescription}}` affichent « Private alert », parce que l'épisode n'est pas privé. Une description est conservée entière, quelle que soit sa longueur, et un titre de plus de 500 caractères est raccourci pour tenir et se termine par « … ». Si une règle correspond à une alerte mais ne peut pas lui ouvrir d'épisode, le fil d'activité de l'alerte affiche **Épisode non ouvert** avec la raison, et vous pouvez ajouter l'alerte à un épisode depuis la liste des alertes.

## Comment se comporte un épisode

Un épisode parcourt vos états d'alerte, la même liste que celle des alertes, et a ses propres propriétaires, notes, cause racine et notes de remédiation.

- **Sa gravité monte avec ses alertes.** Il commence avec la gravité de sa première alerte, et prend celle de toute alerte plus grave qui le rejoint, « plus grave » signifiant plus haut dans **Alertes → Paramètres → États et gravités → Gravité de l'alerte**.
- **Son état fait bouger ses alertes.** Prenez en compte ou résolvez un épisode, ou faites-le passer dans un état à vous, et chaque alerte qu'il contient suit, sauf une alerte déjà dans cet état ou au-delà. Le déplacement de chaque alerte figure dans sa propre chronologie et son fil d'activité. Dans Slack et Microsoft Teams, le changement d'état de l'épisode lui-même indique combien de ses alertes ont suivi : un message, pas un par alerte. Une alerte qui a son propre canal y est aussi informée de son déplacement, comme lorsqu'elle bouge seule. Un canal où publient vos règles d'alertes et qui n'est pas informé de l'épisode est informé une fois des alertes qu'il a déplacées, en un seul message qui les nomme.
- **Il se résout de lui-même** dès que toutes ses alertes sont résolues. **Attendre avant de résoudre un épisode** le garde d'abord ouvert ce nombre de minutes, au cas où une alerte reviendrait. Il se prend aussi en compte de lui-même dès que toutes ses alertes sont prises en compte ou résolues, ce qui arrête ses politiques d’astreinte.
- **Il peut se rouvrir.** Avec **Rouvrir les épisodes résolus récemment** activé, une alerte correspondante qui arrive dans les minutes suivant la résolution de l'épisode le rouvre, au lieu d'en ouvrir un autre. C'est le seul retour vers le haut de la liste des états, et il ne rouvre pas les alertes de l'épisode. Ses politiques d'astreinte s'exécutent alors de nouveau, comme pour un nouvel épisode, sauf s'il est en battement.
- **Les alertes qui le rejoignent sont annoncées ensemble.** Les alertes qu'une règle de regroupement ajoute à l'épisode dans les 10 secondes qui suivent l'arrivée de l'une d'elles sont nommées dans une seule entrée de son fil d'activité, datée du moment où la première d'entre elles l'a rejoint, et cette entrée est publiée une seule fois dans le canal Slack ou Microsoft Teams de l'épisode. Une tempête de mille alertes fait un message, pas mille. Les alertes que vous ajoutez vous-même, ou par l'API ou un flux de travail, sont publiées au fur et à mesure que vous les ajoutez.
- **Ses appels passent en premier.** Les règles et les appels d'astreinte d'un nouvel épisode s'exécutent tout de suite, sur le serveur qui l'a ouvert. Ses canaux Slack et Microsoft Teams et son message **Épisode créé** s'exécutent ensuite, dans une tâche en arrière-plan, et chaque worker exécute un nombre fixe de ces tâches à la fois (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 par défaut) : lors d'une tempête d'alertes, elles attendent leur tour dans la file, et les appels d'astreinte n'y attendent jamais. Un épisode résolu avant que sa tâche ne s'exécute n'a pas de canal à lui ; son message **Épisode créé** part quand même vers les canaux que nomment vos règles. Si ce serveur s'arrête en cours de route (un déploiement ou un plantage), la tâche prend le relais environ une minute plus tard. Elle exécute chaque étape qui n'était pas terminée, et une politique qui a déjà alerté n'alerte pas de nouveau.

> [!WARNING]
> **Résoudre les épisodes inactifs** résout un épisode quand aucune nouvelle alerte ne l'a rejoint pendant les minutes que vous fixez, et résout aussi chaque alerte encore ouverte dedans. Utilisez-le pour du bruit dont vous êtes sûr qu'il ne demande aucune réponse.

## Qui un épisode alerte

Une nouvelle alerte est d'abord regroupée. Ses propres politiques d'astreinte s'exécutent juste après, qu'elle rejoigne un épisode ou non. Un épisode ajoute les siennes :

```mermaid title="Une alerte qui ouvre un épisode alerte deux fois ; une qui le rejoint, une fois"
flowchart TB
    alert["Nouvelle alerte"] --> grouped{"Regroupement"}
    grouped -->|"Ouvre un épisode"| ep["Les politiques de<br/>l'épisode s'exécutent"]
    grouped -->|"Rejoint un épisode"| own["Les politiques de<br/>l'alerte s'exécutent"]
    ep --> own
```

- **Un nouvel épisode** exécute les **Politiques d'astreinte** de la règle, plus celles de toute règle correspondante de l'onglet **Règles d'épisode** de **Alertes → Règles → Règles d'astreinte**.
- **Une alerte qui rejoint un épisode ouvert** n'exécute que ses propres politiques. Celles de l'épisode ne s'exécutent pas à nouveau. Avec **Notifier sur l'épisode plutôt que chaque alerte** activé, ni elle ni l'alerte qui a ouvert l'épisode n'exécutent leurs propres politiques : seul l'épisode alerte.
- **Une alerte qui attend d'autres alertes** n'exécute elle aussi que ses propres politiques. Quand **Attendre d'autres alertes** est activé et que les politiques de la règle sont les seules à alerter, une alerte isolée n'alerte personne tant qu'il n'y en a pas assez en cours.
- **Répondre à l'appel d'un épisode** prend en compte l'épisode, et avec lui chaque alerte qu'il contient.

> [!TIP]
> Pour alerter une fois par problème plutôt qu'une fois par alerte, placez les politiques d'astreinte sur vos règles de regroupement et retirez-les des alertes : des critères du moniteur, du formulaire de création et de vos règles d'astreinte d'alertes.

Les propriétaires de l'épisode en sont informés aussi : **Épisode d'alerte créé**, **État de l'épisode d'alerte modifié** et **Alerte ajoutée à l'épisode d'alerte** sont activés par e-mail par défaut, dans **Paramètres utilisateur → Paramètres de notification**, dans l'onglet **Alertes**. Les **Propriétaires de l'épisode** de la règle deviennent propriétaires de chaque épisode qu'elle ouvre, et sont prévenus comme n'importe quel autre propriétaire. Ils sont ajoutés avant que Slack et Microsoft Teams ne soient informés de l'épisode, si bien qu'une règle de notification qui porte sur le propriétaire d'un épisode publie son message de création.

## Créer un épisode à la main

:::steps
### Ouvrir le formulaire

Allez dans **Alertes → Tous les épisodes** et cliquez sur **Créer un épisode**. Le formulaire **Créer un nouvel épisode d'alerte** s'ouvre.

### Décrire l'épisode

Dans **Détails de l'épisode**, remplissez le **Titre** et, si vous le souhaitez, une **Gravité de l'alerte** et une **Description**. **État initial** et **Étiquettes** attendent sous **Plus de champs**.

### Choisir qui est alerté et qui en est propriétaire

Dans **Astreinte et propriétaires**, choisissez une **Politique d'astreinte** à exécuter à la création de l'épisode, et ses **Propriétaires**. Cliquez ensuite sur **Créer un épisode**.

Chaque équipe dont vous êtes membre est à un clic sous **Propriétaires**, et le récapitulatif liste les règles de propriétaire qui en ajouteront d'autres. Les propriétaires que vous choisissez, ceux des règles de propriétaire et les étiquettes des règles d'étiquettes qui correspondent sont ajoutés avant que Slack et Microsoft Teams ne soient informés de l'épisode, si bien qu'une règle de notification qui porte sur le propriétaire ou les étiquettes d'un épisode le publie aussi.

### Ajouter les alertes

Ouvrez la page **Alertes des membres** de l'épisode, cliquez sur **Ajouter des alertes** et cochez les alertes qui en font partie, autant qu'il vous en faut à la fois. Pour partir plutôt des alertes, sélectionnez-les dans la liste **Alertes** et choisissez **Ajouter à un nouvel épisode** dans **Actions groupées** (voir [Épisodes](/docs/incidents/episodes)).
:::

Un épisode que vous créez n'a pas de règle de regroupement : la liste affiche donc sa **Règle de regroupement** comme **Manuel**, et aucun paramètre de cycle de vie ne s'applique à lui. Il se résout tout de même de lui-même dès que toutes ses alertes sont résolues.

## Ce que montre chaque page d'un épisode

| Section du menu latéral | Pages                                                                       |
| ----------------------- | --------------------------------------------------------------------------- |
| **Vue d'ensemble** | **Vue d'ensemble**, **Chronologie d'état**, **Alertes des membres**, **Propriétaires** |
| **Investigation** | **Description**, **Cause racine**, **Remédiation**, **Notes privées** |
| **Développeurs** | **Terraform**, **Crossplane**, **API**, **CLI**, **Assistants IA** |
| **Avancé** | **Journaux d'audit**, **Supprimer l'épisode** |

**Développeurs** et **Avancé** commencent repliées. Sur la **Vue d'ensemble**, l'en-tête nomme les **Propriétaires** de l'épisode, équipes d'abord, et indique sous chacun de vos états quand l'épisode y est arrivé et qui l'y a fait passer — **Automatiquement** sous le premier, quand une règle de regroupement l'a ouvert. La carte **Ce qui s'est passé** ouvre la page — la description de l'épisode et sa **Cause racine** — puis **Alertes de cet épisode** et le **Flux de l'épisode**, à côté de la carte **Détails de l'épisode** : son numéro, son nombre d'alertes, sa règle de regroupement et ses politiques d'astreinte. Son en-tête propose **Prendre en compte** et **Résoudre**, et **Marquer comme {{state}}** pour vos propres états, comme celui d'une alerte.

La page **Cause racine** trace les métriques derrière l'épisode à côté de sa cause racine : celles de sa première alerte, la plus tôt créée, comme les trace la carte de télémétrie de sa **Vue d'ensemble**, autour du début de l'épisode et avec ses moments marqués, pour que vous puissiez les lire sur n'importe quelle plage autour de lui pendant que vous notez pourquoi il s'est produit. Quand cette alerte n'a gardé aucun instantané d'un contrôle de métriques (une alerte créée à la main sur un moniteur de métriques, par exemple), la page trace les métriques de ce moniteur telles que le moniteur les lit maintenant, et le dit.

**Alertes → Épisodes actifs** liste les épisodes pas encore résolus, et le badge à côté les compte.

## Dépannage

:::details Une nouvelle alerte n'a pas rejoint l'épisode attendu
Vérifiez, dans l'ordre : que la règle est activée ; qu'aucune règle au-dessus n'a correspondu à l'alerte en premier ; que l'alerte remplit les conditions de la règle ; qu'elle a la même clé de regroupement que les alertes de l'épisode, comme le même moniteur ; et, avec la fenêtre de temps activée, qu'elle est arrivée dans la fenêtre suivant la dernière alerte de l'épisode. Une alerte créée déjà prise en compte n'ouvre jamais d'épisode, et une alerte créée résolue n'est jamais regroupée.
:::

:::details Nous avons été alertés deux fois pour un seul problème
La politique d'astreinte propre à l'alerte s'est exécutée, et celle du nouvel épisode aussi. Gardez les politiques sur la règle de regroupement, et retirez-les des critères, du formulaire ou des règles d'astreinte de l'alerte.
:::

:::details Un épisode s'est résolu de lui-même
Toutes ses alertes étaient résolues, l'épisode s'est donc résolu une fois son attente écoulée. Quand **Résoudre les épisodes inactifs** est activé, il résout aussi un épisode qui n'a reçu aucune nouvelle alerte pendant cette durée.
:::

## Étapes suivantes

:::cards
- [Règles et paramètres des alertes](/docs/alerts/settings): Les autres règles qui agissent sur les nouvelles alertes et les nouveaux épisodes.
- [États et sévérités des alertes](/docs/alerts/states-and-severities): Les états que traverse un épisode.
- [Règles d'escalade](/docs/on-call/escalation-rules): Comment les politiques qu'exécute un épisode alertent les personnes.
- [Paramètres et automatisation des incidents](/docs/incidents/settings): Les règles de regroupement des incidents.
:::
