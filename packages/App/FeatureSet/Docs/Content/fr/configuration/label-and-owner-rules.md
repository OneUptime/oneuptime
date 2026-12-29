# Règles d'étiquettes et de propriétaires

Les règles d'étiquettes et les règles de propriétaires organisent vos ressources à votre place. Une **règle d'étiquettes** ajoute des étiquettes à chaque nouvelle ressource qui lui correspond, et une **règle de propriétaires** lui ajoute des utilisateurs et des équipes comme propriétaires : un nouvel incident de base de données reçoit l'étiquette _Base de données_ et appartient à l'équipe base de données sans que personne ait à y penser.

:::cards
- [Créer une règle](#créer-une-règle): Deux étapes : ce à quoi la règle correspond, puis ce qu'elle ajoute.
- [Hériter des étiquettes et des propriétaires](#hériter-des-étiquettes-et-des-propriétaires): Transmettre ce que portent les moniteurs, hôtes et services d'un événement.
- [Quand les règles s'exécutent](#quand-les-règles-sexécutent): Les nouvelles ressources, et **Exécuter maintenant** pour celles que vous avez déjà.
:::

## Fonctionnement

Les règles s'exécutent quand une ressource est créée. Chaque règle activée vérifie ses conditions sur la nouvelle ressource, et chaque règle qui correspond ajoute ce qu'elle ajoute.

```mermaid title="Ce qui se passe quand une ressource est créée"
flowchart TB
    C["Une ressource est créée"] --> R["Chaque règle activée<br/>pour ce type de ressource"]
    R --> M{"Les conditions<br/>correspondent ?"}
    M -->|"Non"| X["Rien n'est ajouté"]
    M -->|"Oui"| A["Étiquettes ou<br/>propriétaires ajoutés"]
    A --> N["Propriétaires notifiés si<br/>Notifier les propriétaires est activé"]
```

Les étiquettes et les propriétaires servent à filtrer et à regrouper les ressources, déterminent qui OneUptime prévient à leur sujet et ce que couvrent les [autorisations limitées par étiquettes ou à ses propres ressources](/docs/permissions/index). Les règles les gardent cohérents sans que personne ait à y penser.

## Où trouver les règles

Chaque produit doté d'étiquettes et de propriétaires a les deux, dans ses **Paramètres** (pour les moniteurs, les pages de statut, les incidents, les alertes, la maintenance planifiée et Sécurité des données, dans **Règles**) : moniteurs, incidents et épisodes d'incident, alertes et épisodes d'alerte, événements de maintenance, pages de statut, services, hôtes, clusters Kubernetes, hôtes Docker, clusters Docker Swarm, hôtes Podman, clusters Proxmox, clouds OpenStack, vCenter VMware, clusters Ceph, baies de stockage, bases de données, magasins de données, tables, files d'attente, flottes IoT, fonctions serverless, ressources cloud, applications RUM, tableaux de bord, politiques d'astreinte, plannings d'astreinte, politiques d'appels entrants, flux de travail, runbooks, équipements réseau et SLO.

Par exemple, les règles d'étiquettes des moniteurs se trouvent dans **Moniteurs → Règles → Règles d'étiquettes**, et celles des SLO dans **SLO → Paramètres → Règles d'étiquettes**. **Paramètres** et **Règles** sont repliés au départ dans le menu latéral : cliquez sur le titre de la section pour l'ouvrir. Les pages des incidents et des alertes ont un onglet **Règles d'incident** (ou **Règles d'alerte**) et un onglet **Règles d'épisode**.

## Créer une règle

Toutes les règles d'étiquettes et de propriétaires se créent de la même façon, en deux étapes.

:::steps
### Ouvrir la liste des règles

Ouvrez la page **Règles d'étiquettes** ou **Règles de propriétaire** du produit et cliquez sur son bouton de création, qui porte le nom de la règle, par exemple **Créer : Règle d'étiquettes des moniteurs**.

### Choisir ce à quoi la règle correspond

À l'étape **Correspondance**, **S'applique à** démarre sur toute nouvelle ressource, par exemple **Tous les hôtes** pour une règle d'hôte. Pour restreindre la règle, choisissez **Uniquement les hôtes qui correspondent aux conditions** et remplissez la condition qui s'ouvre ; cliquez sur **Ajouter une condition** pour chaque autre condition que la ressource doit remplir. Avec deux conditions ou plus, choisissez **Toutes requises** ou **Au moins une requise**. Une règle d'étiquettes d'incident ou d'alerte peut aussi porter sur le **Type de moniteur**, pour que tout ce que signalent vos moniteurs de certificats reçoive la même étiquette.

### Choisir ce que la règle ajoute

À l'étape **Étiquettes**, choisissez les **Étiquettes à ajouter**. Pour une règle de propriétaires, l'étape s'appelle **Propriétaires** : **Ajouter un propriétaire** ouvre une seule liste de personnes et d'équipes.

Le **Nom** est rempli d'après vos choix (_Ajouter Production_, _Ajouter Platform comme propriétaires_) et suit vos choix jusqu'à ce que vous saisissiez votre propre nom. Une règle qui ne fait qu'hériter est nommée d'après ce dont elle hérite (voir plus bas).

### Vérifier les champs repliés

**Plus de champs** contient la **Description** facultative et, pour une règle de propriétaires, **Notifier les propriétaires**, activé par défaut : les propriétaires qu'une règle ajoute reçoivent la même notification « vous avez été ajouté comme propriétaire » qu'un propriétaire ajouté à la main. Désactivez-le pour ajouter des propriétaires sans les prévenir.

### Enregistrer la règle

À la dernière étape, cliquez de nouveau sur le bouton qui porte le nom de la règle, par exemple **Créer : Règle d'étiquettes des moniteurs**. La règle démarre activée, et la liste l'affiche avec une pastille verte **Activé**.
:::

Une nouvelle règle doit ajouter quelque chose : au moins une étiquette (ou un propriétaire) ou, pour une règle d'incident, d'alerte ou de maintenance planifiée, quelque chose dont elle hérite (voir plus bas). Pour mettre une règle en pause sans la supprimer, désactivez **Activé** dans son formulaire de modification ; la liste affiche alors une pastille grise **Désactivé**. Sur une règle de propriétaires d'incident ou d'alerte, une équipe sous **Équipe du créateur** suffit aussi.

### Quelle que soit la façon dont la règle est créée

Il en va de même pour une règle créée par l'API, Terraform, un flux de travail ou une [importation de règles d'étiquettes](/docs/configuration/label-rule-import-export) : OneUptime refuse une nouvelle règle qui n'ajoute rien, avec un message qui nomme les champs à remplir. Ces messages sont en anglais dans toutes les langues.

| Règle | Message |
| --- | --- |
| Règle d'étiquettes | This label rule adds nothing. Choose at least one label in Labels to Add. |
| Règle d'étiquettes d'incident, d'alerte ou de maintenance planifiée | This label rule adds nothing. Choose at least one label in Labels to Add, or turn on an Inherit Labels switch. |
| Règle de propriétaires | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams. |
| Règle de propriétaires d'incident ou d'alerte | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, a team in Creator's Teams, or turn on an Inherit Owners switch. |
| Règle de propriétaires de maintenance planifiée | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, or turn on an Inherit Owners switch. |

- **API** : définissez `labelsToAdd` (ou `ownerUsers` / `ownerTeams`) sur au moins un enregistrement du projet, ou l'un des interrupteurs `inheritLabelsFrom…` (`inheritOwnersFrom…`) de la règle sur `true`, un booléen JSON. Sur une règle de propriétaires d'incident ou d'alerte, une équipe dans `creatorTeams` suffit aussi.
- **Terraform** : une ressource de règle d'étiquettes ou de propriétaires qui n'ajoute rien échoue à `terraform apply` avec le message ci-dessus. Donnez-lui `labels_to_add` (ou `owner_users` / `owner_teams`) ou activez l'un de ses interrupteurs d'héritage.

Les règles que vous avez déjà ne sont pas touchées : voir [Modifier une règle](#modifier-une-règle).

## Hériter des étiquettes et des propriétaires

Les règles d'incident, d'alerte et de maintenance planifiée peuvent aussi transmettre ce que portent les ressources concernées par un événement. Sous **Étiquettes à ajouter** (ou **Propriétaires**), la section repliée **Hériter des étiquettes** (ou **Hériter des propriétaires**) contient six interrupteurs :

- **Hériter des étiquettes des moniteurs** : chaque étiquette des moniteurs de l'incident est aussi ajoutée à l'incident. Une alerte n'a qu'un moniteur ; pour une règle d'alerte, l'interrupteur s'appelle donc **Hériter des étiquettes du moniteur** (et pour une règle de propriétaires d'alerte, **Hériter des propriétaires du moniteur**).
- **Hériter des étiquettes des hôtes**, **Hériter des étiquettes des clusters Kubernetes**, **Hériter des étiquettes des hôtes Docker**, **Hériter des étiquettes des hôtes Podman** et **Hériter des étiquettes des services** font de même pour ces ressources.

Les règles de propriétaires ont les six mêmes interrupteurs pour les propriétaires (**Hériter des propriétaires des moniteurs**, etc.). Tant qu'aucun interrupteur n'est activé, la section repliée indique à quoi elle sert ; pour une règle qui hérite, elle s'ouvre d'elle-même. Les règles d'épisode n'ont pas d'interrupteurs d'héritage.

Une règle qui hérite peut laisser **Étiquettes à ajouter** (ou **Propriétaires**) vide : elle ajoute ce dont elle hérite. Une telle règle est nommée d'après ce dont elle hérite :

| Interrupteurs activés | Nom |
| --- | --- |
| **Hériter des étiquettes des moniteurs** | _Hériter des étiquettes : moniteurs_ |
| **Hériter des étiquettes des moniteurs** et **Hériter des étiquettes des hôtes** | _Hériter des étiquettes : moniteurs, hôtes_ |
| **Hériter des étiquettes du moniteur**, pour une règle d'alerte | _Hériter des étiquettes : moniteur_ |

Le nom suit les interrupteurs jusqu'à ce que vous choisissiez une étiquette (la règle est alors nommée d'après ses étiquettes) ou que vous saisissiez votre propre nom.

### L'équipe du créateur

Une règle de propriétaires d'incident ou d'alerte a une entrée de plus, la dernière de sa section **Hériter des propriétaires** : **Équipe du créateur**, une liste d'équipes. Quand la personne qui déclare un incident correspondant, ou crée une alerte correspondante, est membre d'une équipe de la liste, cette équipe devient elle aussi propriétaire. C'est une liste plutôt que toutes ses équipes, car chacun rejoint par défaut l'équipe **Membres** du projet, et rendre tout le monde propriétaire n'aide personne. Un incident ou une alerte créé par un moniteur, un flux de travail, un formulaire ou une clé API n'a pas de créateur, et ne reçoit donc aucune de ces équipes. Elles sont notifiées selon **Notifier les propriétaires** de la règle, et une règle qui n'ajoute qu'elles s'appelle _Ajouter l'équipe du créateur comme propriétaire_. Via l'API, la liste est `creatorTeams`.

La personne qui déclare un incident ou crée une alerte en devient propriétaire quoi que disent les règles, et les formulaires de création listent dans leur récapitulatif chaque règle de propriétaire qui s'exécutera, et qui elle ajoutera : voir [Qui en sera propriétaire](/docs/incidents/declaring-incidents#qui-en-sera-propriétaire).

## Modifier une règle

Le formulaire de modification d'une règle a les deux mêmes étapes et ajoute l'interrupteur **Activé**. Il n'exige pas ce que la règle ajoute : une règle enregistrée avant que OneUptime ne le demande (par l'API, Terraform, une importation ou l'ancien formulaire) peut n'ajouter rien du tout, et une modification peut retirer tout ce qu'une règle ajoute.

Une telle règle peut toujours être renommée, désactivée ou supprimée, y compris par l'API et Terraform. La liste marque une règle qui n'ajoute rien avec **N'ajoute rien** à côté de son statut, tout comme la page de la règle. Modifiez-la pour choisir ce qu'elle ajoute, ou supprimez-la.

Une règle dont les étiquettes de correspondance sont toutes supprimées est désactivée au lieu de correspondre à toutes les ressources, et la liste la signale par **Limitée à des éléments supprimés** à côté de son statut. Modifiez-la pour choisir ce à quoi elle correspond, puis réactivez-la. Voir [Quand les éléments auxquels une règle est limitée sont supprimés](/docs/incidents/settings#quand-les-éléments-auxquels-une-règle-est-limitée-sont-supprimés).

## Quand les règles s'exécutent

Chaque règle activée s'exécute quand une ressource est créée, depuis le tableau de bord ou par l'API, et chaque règle qui correspond ajoute ce qu'elle ajoute :

- Si plusieurs règles correspondent, elles ajoutent toutes leurs étiquettes et leurs propriétaires.
- Une règle ne retire jamais rien : ni les étiquettes ou propriétaires ajoutés à la main, ni ceux qu'elle a ajoutés elle-même.
- Une règle désactivée ne fait rien.

Une règle écrite aujourd'hui s'applique aux ressources créées après elle. Pour l'appliquer à celles que vous avez déjà, utilisez **Exécuter maintenant** : voir [Exécuter des règles sur les ressources existantes](/docs/configuration/run-rules-now). Les règles d'étiquettes peuvent aussi être copiées d'un projet à l'autre : voir [Importer et exporter des règles d'étiquettes](/docs/configuration/label-rule-import-export).

## Modèles

Un modèle dans les conditions d'une règle est une expression régulière dans la syntaxe de JavaScript, comme `^checkout-.*`, et ignore la casse. OneUptime l'exécute en un temps qui ne croît qu'avec le texte qu'il lit, quelle que soit la façon dont le modèle est écrit. Les assertions avant et arrière fonctionnent, comme `^prod-(?!test)` et `(?<=db-)\d+`.

Deux sortes de modèles ne peuvent pas s'exécuter ainsi. Une règle qui en contient un est refusée à l'enregistrement, depuis le tableau de bord, l'API, Terraform ou une importation, avec un message qui indique quoi changer :

- Une référence arrière, comme `\1` ou `\k<name>`, qui correspond de nouveau à ce qu'un groupe précédent a trouvé.
- Un modèle trop grand pour être exécuté, comme un modèle qui répète une partie des milliers de fois.

Une règle enregistrée plus tôt avec l'un d'eux ne correspond à rien tant que vous ne changez pas son modèle. Cela vaut pour toute sorte de règle qui a des modèles, pas seulement les règles d'étiquettes et de propriétaires.

Les règles d'un même type d'un projet partagent aussi une réserve de travail pour chaque ressource qu'elles vérifient. Elle dépasse de loin ce dont de vraies règles ont besoin : dix mille modèles simples y tiennent, et chaque texte que lisent les règles, comme une longue description, l'augmente à la mesure de sa longueur. Une règle dont les modèles demandent plus que ce qui reste ne correspond pas à cette ressource, même quand sa condition est qu'un texte ne corresponde pas. Une règle de confidentialité qui ne peut pas être vérifiée entièrement compte au contraire comme correspondante : l'incident, l'alerte ou l'épisode devient privé, et son fil d'activité nomme les règles qui n'ont pas pu être vérifiées.

## Règles écrites par l'API ou Terraform

Le tableau de bord enregistre ce à quoi une règle s'applique sous forme de conditions, dans le champ `criteria` de la règle. L'API, Terraform, la CLI et les flux de travail peuvent aussi les écrire, ou écrire un réglage pour chaque chose que la règle vérifie, comme `hostNamePattern` ou `hostLabels` pour une règle d'hôte. Ces deux écritures disent la même chose :

```json
{ "hostNamePattern": "^db-" }
```

```json
{
  "criteria": {
    "schemaVersion": 1,
    "filterCondition": "All",
    "filters": [
      {
        "field": "hostNamePattern",
        "operator": "MatchesPattern",
        "value": "^db-"
      }
    ]
  }
}
```

Une règle qui a des `criteria` ne suit qu'elles, et c'est ce qui a été écrit en dernier qui compte. Cela vaut pour toute sorte de règle, pas seulement les règles d'étiquettes et de propriétaires :

- **Un réglage écrit dans une règle qui a des conditions** remplace ce qu'elles en disaient. `criteria` devient `null`, et les autres réglages de la règle reprennent ce que disaient les conditions.
- **Les réglages ne peuvent pas tout dire** : ni **Au moins une requise** ni **Ne contient pas**, par exemple. Une modification qui perdrait une telle condition est refusée, avec un message qui indique quoi envoyer à la place.
- **`criteria` et des réglages envoyés ensemble** doivent dire la même chose, sinon la requête est refusée.
- **Pour revenir aux réglages**, envoyez-les avec `criteria` à `null`.

Enregistrer une règle dans le tableau de bord ne change ce à quoi elle s'applique que si vous changez ses conditions. Si quelqu'un le fait et que Terraform gère la règle, le plan suivant montre la différence, et le `terraform apply` suivant remet la règle à ce que dit le fichier. S'il est refusé, parce que les nouvelles conditions disent ce que les réglages ne peuvent pas dire, mettez `criteria` dans le fichier ou remplacez la règle par une nouvelle : `terraform apply -replace`.

## Étapes suivantes

:::cards
- [Exécuter des règles sur les ressources existantes](/docs/configuration/run-rules-now): Appliquer une règle aux ressources que vous avez déjà.
- [Importer et exporter des règles d'étiquettes](/docs/configuration/label-rule-import-export): Copier des règles d'étiquettes entre projets au format JSON.
- [Paramètres et automatisation des incidents](/docs/incidents/settings): Les autres règles qu'un incident peut exécuter.
- [Règles d'étiquettes et de propriétaires des SLO](/docs/slo/label-and-owner-rules): Ce sur quoi portent les règles des SLO.
:::
